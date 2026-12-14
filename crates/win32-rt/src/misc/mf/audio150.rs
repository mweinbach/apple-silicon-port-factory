//! Retail-verified local SAMI Media Foundation byte-stream plugin factory for
//! `mf.dll`:
//! - `MFCreateSAMIByteStreamPlugin` (`CSAMIByteStreamPlugin` implementing
//!   `IMFByteStreamHandler` -> `CSAMIMediaSource` implementing
//!   `IMFMediaSource`, `IMFMediaEventGenerator`, `IMFGetService`, and
//!   `IMFSAMIStyle`, plus `IMFMediaStream` caption delivery)
//!
//! # Static factual ABI evidence
//! 1. `MFCreateSAMIByteStreamPlugin`:
//!    - Retail `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`, SHA-256
//!      `0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`),
//!      ord `#57`, RVA `0x43220` (`retl $0x8` -> 2 args:
//!      `HRESULT WINAPI MFCreateSAMIByteStreamPlugin(REFIID riid, void **ppvHandler)`):
//!      calls `api-ms-win-core-com-l1-1-0.dll!CoCreateInstance` with
//!      `CLSID_SAMIByteStreamPlugin` (`{7a56c4cb-d678-4188-85a8-ba2ef68fa10d}`,
//!      `0x10004004`), `pUnkOuter = NULL`, `dwClsContext = CLSCTX_INPROC_SERVER (1)`,
//!      `riid`, `ppvHandler`.
//!    - Retail x64 `mfsrcsnk.dll` `10.0.28000.3086` (`ImageBase 0x180000000`,
//!      MSDL `4E804E791ce000`, SHA-256
//!      `f6d435025f8138bc4a9c3252e47b6db42331ccd3bfa8bcc15aaec4acb56aca95`)
//!      and CodeView PDB `mfsrcsnk.pdb` (`03C365FBB85F569999E286B4D4B4503C1`):
//!      - `CLSID_SAMIByteStreamPlugin` (`0x180196018`):
//!        `{7a56c4cb-d678-4188-85a8-ba2ef68fa10d}`.
//!      - `CSAMIByteStreamPlugin` ATL interface map (`0x18018b210`): exposes
//!        `IID_IUnknown` and `IID_IMFByteStreamHandler`
//!        (`{bb420aa4-765b-4a1f-91fe-d6a8a143924c}`), vtable `0x1801857a8`.
//!      - `CSAMIByteStreamPlugin::GetMaxNumberOfBytesRequiredForResolution`
//!        (`0x180083610`): null `pqwBytes` returns `E_POINTER` (`0x80004003`);
//!        otherwise writes `6` (`strlen("<SAMI>")`) and returns `S_OK`.
//!      - `CBaseMediaSourceByteStreamPlugin::BeginCreateObject` (`0x1800571b0`),
//!        `EndCreateObject` (`0x1800685f0`), `CancelObjectCreation` (`0x180085fe0`):
//!        null `pByteStream`/`pCallback`/`pResult`/`pObjectType`/`ppObject`/
//!        `pIUnknownCancelCookie` return `E_POINTER`.
//!      - `CSAMIByteStreamPlugin::OnReadSignature` (`0x180083720`): reads 6 bytes
//!        at offset 0; fewer than 6 bytes returns `MF_E_CANNOT_PARSE_BYTESTREAM`
//!        (`0xC00D36F0`); compares with `"<SAMI>"` (`0x1801978b8`) via `strncmp`
//!        (`IAT 0x18018d1b8`), returning `MF_E_INVALID_FILE_FORMAT` (`0xC00D36BE`)
//!        on mismatch.
//!      - `CSAMIMediaSource` (`0x180118818`..`0x18011f6ab`):
//!        - `QueryInterface` (`0x18011edd0`): exposes `IUnknown`,
//!          `IMFMediaEventGenerator`, `IMFMediaSource`, `IMFGetService`, and
//!          `IMFSAMIStyle` (`{a7e025dd-5303-4a62-89d6-e747e1efac73}`, `0x1801a0470`).
//!        - `GetService` (`0x18011a1f0`): matches `MF_SAMI_SERVICE`
//!          (`{49a89ae7-b4d9-4ef2-aa5c-f65a3e05ae4e}`, `0x180196eb0`) +
//!          `IID_IMFSAMIStyle`, returning `E_NOINTERFACE` for other IIDs on
//!          `MF_SAMI_SERVICE` and `MF_E_UNSUPPORTED_SERVICE` otherwise.
//!        - `IMFSAMIStyle` vtable (`0x1801897f0`):
//!          `[3] GetStyleCount(DWORD*)`, `[4] GetStyles(PROPVARIANT*)`,
//!          `[5] SetSelectedStyle(LPCWSTR)`, `[6] GetSelectedStyle(LPWSTR*)`.
//!          Initial selected style index is `0` when styles exist (`0x18011d0b1`)
//!          or `-1` (`""`) otherwise; `SetSelectedStyle(L"")` clears selection
//!          to `-1` (`0x18011f1c0`); `GetStyles` clears the `PROPVARIANT` and
//!          populates `VT_VECTOR | VT_LPWSTR` when `count > 0` (`0x18011a707`,
//!          `0x18000ffd0`) or leaves `VT_EMPTY` when `count == 0`.
//!        - `OnGetStreamMediaType` (`0x18011b420`): sets `MF_MT_MAJOR_TYPE` =
//!          `MFMediaType_SAMI` (`{e69669a0-3dcd-40cb-9e2e-3708387c0616}`,
//!          `0x180195f00`) and `MF_MT_ALL_SAMPLES_INDEPENDENT` = `1`.
//!        - `OnPopulateStreamDescriptor` (`0x18011c170`): sets `MF_SD_LANGUAGE`
//!          (`{00af2180-bdc2-423c-abca-f503593bc121}`, `0x1801973a8`) from CSS
//!          `lang` and `MF_SD_SAMI_LANGUAGE`
//!          (`{36fcb98a-6cd0-44cb-acb9-a8f5600dd0bb}`, `0x180197418`) from CSS
//!          `Name`.
//!        - `OnPopulatePD` (`0x18011b7f0`): sets `MF_PD_SAMI_STYLELIST`
//!          (`{e0b73c7f-486d-484e-9872-4de5192a7bf8}`, `0x180197330`) blob
//!          (`[u32 count][u32 cbBytesWithNul, UTF-16LE + NUL]...`) and
//!          `MF_PD_DURATION` (`duration_ms * 10_000`, `0x18011b10e`); selects
//!          stream 0 by default (`0x18011eaa2`).
//!        - `OnSamplesNeeded` (`0x18011d6e0`): formats optional speaker block
//!          and caption block using `<P STYLE="%s %s %s">...</P>` (`0x1801a02f8`,
//!          `0x1801a0338`) with NUL termination (`SetCurrentLength(len + 1)`,
//!          `0x18011dbc6`), `SampleTime = start_ms * 10_000`, and
//!          `SampleDuration = (next_start_ms - start_ms) * 10_000`.
//!    - Security boundary: strictly local seekable `IMFByteStream` parsing only;
//!      zero network access; remote URL schemes and UNC authorities passed as
//!      optional `pwszURL` hints are rejected with `MF_E_UNSUPPORTED_SCHEME`.
//!
//! 2. `MFCreateLPCMByteStreamPlugin` (intentionally left unresolved):
//!    - Retail `mf.dll` `10.0.22621.755` (ord `#40`, RVA `0x42d00`) calls
//!      `CoCreateInstance(&CLSID_LPCMByteStreamPlugin, NULL, CLSCTX_INPROC_SERVER, riid, ppvHandler)`
//!      with `CLSID_LPCMByteStreamPlugin = {3ffb3b8c-eb99-472b-8902-e1c1b05f07cf}`
//!      (`0x10003fe4`), the DLNA/network `audio/L16` LPCM Byte Stream Handler
//!      registered to `mfnetsrc.dll` (verified absent from x64 `mfsrcsnk.dll`,
//!      `mfcore.dll`, `mfmp4srcsnk.dll`, `mfmkvsrcsnk.dll`, `mfmpeg2srcsnk.dll`,
//!      `mfasfsrcsnk.dll`, `mfmediaengine.dll`, `mfsvr.dll`, `mfaudiocnv.dll`,
//!      `mfds.dll`, `mfps.dll`, `mfreadwrite.dll`, `mfplat.dll`, `dlnashext.dll`,
//!      `mftranscode.dll`, `wmp.dll`).
//!    - 0 of 235 `mfnetsrc.dll` builds are hosted on MSDL, no public Windows SDK
//!      or Wine header documents `CLSID_LPCMByteStreamPlugin`'s internal
//!      `audio/L16` MIME/probe/stream ABI, and networking is excluded.
//!
//! # Parent wiring
//! In `crates/win32-rt/src/misc/mf.rs`:
//! - `mod audio150;`
//! - `pub use audio150::MFCreateSAMIByteStreamPlugin;`
//! - `// @exports MFCreateSAMIByteStreamPlugin`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::com::{
    com_call_slot, com_call_slot_raw, guid, register_vtable_once, ComPtr, Guid, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
use crate::misc::mferror::{
    MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_CANNOT_PARSE_BYTESTREAM, MF_E_END_OF_STREAM,
    MF_E_INVALIDSTREAMNUMBER, MF_E_INVALID_FILE_FORMAT, MF_E_INVALID_POSITION,
    MF_E_INVALID_STATE_TRANSITION, MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED,
    MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_NOTACCEPTING, MF_E_OPERATION_CANCELLED, MF_E_SHUTDOWN,
    MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
    MF_E_UNSUPPORTED_SCHEME, MF_E_UNSUPPORTED_SERVICE, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::async_work::async_extension;
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAsyncCallback, IID_IMFGetService, IID_IMFMediaEventGenerator,
    MFASYNC_CALLBACK_QUEUE_IO, MFCreateAsyncResult, MFCreateEventQueue, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample, MFCreateStreamDescriptor,
    MFInvokeCallback, MFPutWorkItem, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_MAJOR_TYPE,
};
use crate::misc::mfreadwrite::{IID_IMFByteStream, MFSampleExtension_CleanPoint};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree, PropVariantClear};
use crate::misc::propsys::InitPropVariantFromStringVector;
use crate::types::{err, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::source_reader::{
    ME_SOURCE_SEEKED, ME_SOURCE_STARTED, ME_STREAM_SEEKED, ME_STREAM_STARTED,
};
use super::{
    check_hr, receive_com, IID_IMFMediaSource, IID_IMFMediaStream, ME_END_OF_PRESENTATION,
    ME_END_OF_STREAM, ME_MEDIA_SAMPLE, ME_NEW_STREAM, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED,
    ME_STREAM_PAUSED, ME_STREAM_STOPPED, ME_UPDATED_STREAM,
};

// ============================================================================
// Corroborated GUIDs, Constants & Bounded Resource Limits
// ============================================================================

/// `MFMediaType_SAMI` (`mfapi.h`, `mfsrcsnk.dll` `0x180195f00`).
const MF_MEDIA_TYPE_SAMI: Guid = guid("e69669a0-3dcd-40cb-9e2e-3708387c0616");

/// `MF_SAMI_SERVICE` (`mfidl.h`, `mfsrcsnk.dll` `0x180196eb0`).
const MF_SAMI_SERVICE: Guid = guid("49a89ae7-b4d9-4ef2-aa5c-f65a3e05ae4e");

/// `IID_IMFSAMIStyle` (`mfidl.h`, `mfsrcsnk.dll` `0x1801a0470`).
const IID_IMF_SAMI_STYLE: Guid = guid("a7e025dd-5303-4a62-89d6-e747e1efac73");

/// `MF_PD_SAMI_STYLELIST` (`mfidl.h`, `mfsrcsnk.dll` `0x180197330`).
const MF_PD_SAMI_STYLELIST: Guid = guid("e0b73c7f-486d-484e-9872-4de5192a7bf8");

/// `MF_SD_SAMI_LANGUAGE` (`mfidl.h`, `mfsrcsnk.dll` `0x180197418`).
const MF_SD_SAMI_LANGUAGE: Guid = guid("36fcb98a-6cd0-44cb-acb9-a8f5600dd0bb");

/// `MF_SD_LANGUAGE` (`mfidl.h`, `mfsrcsnk.dll` `0x1801973a8`).
const MF_SD_LANGUAGE: Guid = guid("00af2180-bdc2-423c-abca-f503593bc121");

/// `MF_PD_DURATION` (`mfidl.h`).
const MF_PD_DURATION: Guid = guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a");

/// `MFSampleExtension_Token` (`mfapi.h`).
const MF_SAMPLE_EXTENSION_TOKEN: Guid = guid("8294da66-f328-4805-b551-00deb4c57a61");

/// `MFSampleExtension_Discontinuity` (`mfapi.h`).
const MF_SAMPLE_EXTENSION_DISCONTINUITY: Guid = guid("9cdf01d9-a0f0-43ba-b077-eaa06cbd728a");

const SAMI_SIGNATURE: &[u8; 6] = b"<SAMI>";
const SAMI_MAX_PROBE_BYTES: u64 = 6;
const HNS_PER_MS: u64 = 10_000;

const MF_RESOLUTION_MEDIASOURCE: u32 = 0x0000_0001;
const MF_RESOLUTION_BYTESTREAM: u32 = 0x0000_0002;
const MF_RESOLUTION_IGNORE_EXTENSION: u32 = 0x0000_0010;
const MF_RESOLUTION_KEEP_ALIVE: u32 = 0x0000_0020;

const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MF_OBJECT_INVALID: u32 = 2;

const MFBYTESTREAM_IS_READABLE: u32 = 0x0000_0001;
const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;

const MFMEDIASOURCE_CAN_SEEK: u32 = 0x0000_0002;
const MFMEDIASOURCE_CAN_PAUSE: u32 = 0x0000_0004;

const PROPVARIANT_SIZE: usize = 24;
const VT_EMPTY: u16 = 0;
const VT_I8: u16 = 20;

const MAX_PENDING_ASYNC_OPS: usize = 256;
const MAX_URL_CHARS: usize = 32_768;
const MAX_STYLE_NAME_CHARS: usize = 4_096;
const MAX_SAMI_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SAMI_READ_CHUNK: usize = 64 * 1024;
const MAX_SAMI_RULES: usize = 256;
const MAX_SAMI_STYLES: usize = 64;
const MAX_SAMI_STREAMS: usize = 32;
const MAX_SAMI_CAPTIONS_PER_STREAM: usize = 16_384;
const MAX_SAMI_SOURCES_PER_STREAM: usize = 4_096;
const MAX_SAMPLE_BYTES: usize = 64 * 1024;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PENDING_ASYNC_OPS: AtomicUsize = AtomicUsize::new(0);

// ============================================================================
// Private Guest-Isolated COM Object Registries
// ============================================================================

/// Guest-visible COM object header: holds ONLY the vtable pointer.
/// Zero Rust ownership, reference counts, or internal state live in
/// guest-writable memory.
#[repr(C)]
struct GuestComHeader {
    vtbl: *const usize,
}

struct PrivateComEntry<T> {
    header: Box<GuestComHeader>,
    expected_vtbl: usize,
    refs: u32,
    state: Arc<T>,
}

unsafe impl<T: Send + Sync> Send for PrivateComEntry<T> {}

struct PrivateComTable<T: Send + Sync> {
    entries: Mutex<HashMap<usize, PrivateComEntry<T>>>,
}

impl<T: Send + Sync> PrivateComTable<T> {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[inline]
    unsafe fn header_intact(entry: &PrivateComEntry<T>) -> bool {
        let ptr = (&*entry.header as *const GuestComHeader).cast::<usize>();
        readable_bytes(ptr.cast::<u8>(), std::mem::size_of::<usize>())
            && ptr.read_unaligned() == entry.expected_vtbl
    }

    fn alloc(&self, vtbl: *const usize, state: Arc<T>) -> Result<*mut c_void, HRESULT> {
        let header = Box::new(GuestComHeader { vtbl });
        let addr = (&*header as *const GuestComHeader) as usize;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.try_reserve(1).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        map.insert(
            addr,
            PrivateComEntry {
                header,
                expected_vtbl: vtbl as usize,
                refs: 1,
                state,
            },
        );
        Ok(addr as *mut c_void)
    }

    fn contains(&self, addr: usize) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&addr)
    }

    fn overlaps_any(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let hdr_len = std::mem::size_of::<GuestComHeader>();
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| spans_overlap(addr, len, base, hdr_len))
    }

    unsafe fn pin(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&(this as usize))?;
        if entry.refs == 0 || !Self::header_intact(entry) {
            return None;
        }
        Some(Arc::clone(&entry.state))
    }

    unsafe fn add_ref(&self, this: *mut c_void) -> u32 {
        if this.is_null() {
            return 0;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    unsafe fn release(&self, this: *mut c_void) -> (u32, Option<Arc<T>>) {
        if this.is_null() {
            return (0, None);
        }
        let removed = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let addr = this as usize;
            let Some(entry) = map.get_mut(&addr) else {
                return (0, None);
            };
            if entry.refs == 0 || !Self::header_intact(entry) {
                return (0, None);
            }
            if entry.refs > 1 {
                entry.refs -= 1;
                return (entry.refs, None);
            }
            map.remove(&addr)
        };
        match removed {
            Some(PrivateComEntry { header, state, .. }) => {
                drop(header);
                (0, Some(state))
            }
            None => (0, None),
        }
    }

    fn revoke(&self, this: *mut c_void) -> Option<Arc<T>> {
        if this.is_null() {
            return None;
        }
        let removed = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        removed.map(|PrivateComEntry { header, state, .. }| {
            drop(header);
            state
        })
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
        supported: &[Guid],
    ) -> HRESULT {
        if ppv.is_null() || !writable_guest(ppv) {
            return E_POINTER;
        }
        // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        ppv.write_unaligned(null_mut());
        if this.is_null() {
            return E_INVALIDARG;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return E_INVALIDARG;
        }
        if iid == IID_IUnknown || supported.contains(&iid) {
            let Some(next) = entry.refs.checked_add(1) else {
                return E_OUTOFMEMORY;
            };
            if inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some() {
                return E_POINTER;
            }
            entry.refs = next;
            drop(map);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

/// Multi-interface private COM registry for `CSAMIMediaSource`, keeping a
/// single canonical `IUnknown` identity and authoritative shared refcount
/// across `IMFMediaSource`/`IMFMediaEventGenerator`, `IMFGetService`, and
/// `IMFSAMIStyle`.
struct SamiSourceEntry {
    hdr_source: Box<GuestComHeader>,
    hdr_service: Box<GuestComHeader>,
    hdr_style: Box<GuestComHeader>,
    refs: u32,
    state: Arc<SamiSourceState>,
}

unsafe impl Send for SamiSourceEntry {}

struct SamiSourceTableInner {
    entries: HashMap<usize, SamiSourceEntry>,
    aliases: HashMap<usize, usize>,
}

struct SamiSourceTable {
    inner: Mutex<SamiSourceTableInner>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceInterfaceKind {
    MediaSource,
    GetService,
    SamiStyle,
}

impl SamiSourceTable {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SamiSourceTableInner {
                entries: HashMap::new(),
                aliases: HashMap::new(),
            }),
        }
    }

    #[inline]
    unsafe fn header_matches(hdr: &GuestComHeader, expected: *const usize) -> bool {
        let ptr = (hdr as *const GuestComHeader).cast::<usize>();
        readable_bytes(ptr.cast::<u8>(), std::mem::size_of::<usize>())
            && ptr.read_unaligned() == expected as usize
    }

    #[inline]
    unsafe fn all_headers_intact(entry: &SamiSourceEntry) -> bool {
        Self::header_matches(&entry.hdr_source, sami_source_vtable())
            && Self::header_matches(&entry.hdr_service, sami_get_service_vtable())
            && Self::header_matches(&entry.hdr_style, sami_style_vtable())
    }

    fn alloc(&self, state: Arc<SamiSourceState>) -> Result<*mut c_void, HRESULT> {
        let hdr_source = Box::new(GuestComHeader {
            vtbl: sami_source_vtable(),
        });
        let hdr_service = Box::new(GuestComHeader {
            vtbl: sami_get_service_vtable(),
        });
        let hdr_style = Box::new(GuestComHeader {
            vtbl: sami_style_vtable(),
        });
        let primary = (&*hdr_source as *const GuestComHeader) as usize;
        let service = (&*hdr_service as *const GuestComHeader) as usize;
        let style = (&*hdr_style as *const GuestComHeader) as usize;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.entries.try_reserve(1).is_err() || guard.aliases.try_reserve(3).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        guard.aliases.insert(primary, primary);
        guard.aliases.insert(service, primary);
        guard.aliases.insert(style, primary);
        guard.entries.insert(
            primary,
            SamiSourceEntry {
                hdr_source,
                hdr_service,
                hdr_style,
                refs: 1,
                state,
            },
        );
        Ok(primary as *mut c_void)
    }

    fn contains(&self, addr: usize) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aliases
            .contains_key(&addr)
    }

    fn overlaps_any(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let hdr_len = std::mem::size_of::<GuestComHeader>();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .aliases
            .keys()
            .any(|&base| spans_overlap(addr, len, base, hdr_len))
    }

    unsafe fn pin(
        &self,
        this: *mut c_void,
        expected: SourceInterfaceKind,
    ) -> Option<(usize, Arc<SamiSourceState>)> {
        if this.is_null() {
            return None;
        }
        let addr = this as usize;
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let &primary = guard.aliases.get(&addr)?;
        let entry = guard.entries.get(&primary)?;
        if entry.refs == 0 || !Self::all_headers_intact(entry) {
            return None;
        }
        let expected_addr = match expected {
            SourceInterfaceKind::MediaSource => (&*entry.hdr_source as *const GuestComHeader) as usize,
            SourceInterfaceKind::GetService => (&*entry.hdr_service as *const GuestComHeader) as usize,
            SourceInterfaceKind::SamiStyle => (&*entry.hdr_style as *const GuestComHeader) as usize,
        };
        if addr != expected_addr {
            return None;
        }
        Some((primary, Arc::clone(&entry.state)))
    }

    unsafe fn add_ref(&self, this: *mut c_void, expected: SourceInterfaceKind) -> u32 {
        if this.is_null() {
            return 0;
        }
        let addr = this as usize;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&primary) = guard.aliases.get(&addr) else {
            return 0;
        };
        let Some(entry) = guard.entries.get_mut(&primary) else {
            return 0;
        };
        if entry.refs == 0 || !Self::all_headers_intact(entry) {
            return 0;
        }
        let expected_addr = match expected {
            SourceInterfaceKind::MediaSource => (&*entry.hdr_source as *const GuestComHeader) as usize,
            SourceInterfaceKind::GetService => (&*entry.hdr_service as *const GuestComHeader) as usize,
            SourceInterfaceKind::SamiStyle => (&*entry.hdr_style as *const GuestComHeader) as usize,
        };
        if addr != expected_addr {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    unsafe fn add_ref_primary(&self, primary: usize) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&primary) else {
            return false;
        };
        if entry.refs == 0 || !Self::all_headers_intact(entry) {
            return false;
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return false;
        };
        entry.refs = next;
        true
    }

    unsafe fn release(
        &self,
        this: *mut c_void,
        expected: SourceInterfaceKind,
    ) -> (u32, Option<Arc<SamiSourceState>>) {
        if this.is_null() {
            return (0, None);
        }
        let addr = this as usize;
        let removed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(&primary) = guard.aliases.get(&addr) else {
                return (0, None);
            };
            let Some(entry) = guard.entries.get_mut(&primary) else {
                return (0, None);
            };
            if entry.refs == 0 || !Self::all_headers_intact(entry) {
                return (0, None);
            }
            let expected_addr = match expected {
                SourceInterfaceKind::MediaSource => {
                    (&*entry.hdr_source as *const GuestComHeader) as usize
                }
                SourceInterfaceKind::GetService => {
                    (&*entry.hdr_service as *const GuestComHeader) as usize
                }
                SourceInterfaceKind::SamiStyle => {
                    (&*entry.hdr_style as *const GuestComHeader) as usize
                }
            };
            if addr != expected_addr {
                return (0, None);
            }
            if entry.refs > 1 {
                entry.refs -= 1;
                return (entry.refs, None);
            }
            let e = guard.entries.remove(&primary);
            if let Some(ref removed) = e {
                let a0 = (&*removed.hdr_source as *const GuestComHeader) as usize;
                let a1 = (&*removed.hdr_service as *const GuestComHeader) as usize;
                let a2 = (&*removed.hdr_style as *const GuestComHeader) as usize;
                guard.aliases.remove(&a0);
                guard.aliases.remove(&a1);
                guard.aliases.remove(&a2);
            }
            e
        };
        match removed {
            Some(entry) => {
                let SamiSourceEntry {
                    hdr_source,
                    hdr_service,
                    hdr_style,
                    state,
                    ..
                } = entry;
                drop(hdr_source);
                drop(hdr_service);
                drop(hdr_style);
                (0, Some(state))
            }
            None => (0, None),
        }
    }

    unsafe fn release_primary(&self, primary: usize) -> Option<Arc<SamiSourceState>> {
        self.release(primary as *mut c_void, SourceInterfaceKind::MediaSource)
            .1
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        expected: SourceInterfaceKind,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || !writable_guest(ppv) {
            return E_POINTER;
        }
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        ppv.write_unaligned(null_mut());
        if this.is_null() {
            return E_INVALIDARG;
        }
        let addr = this as usize;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&primary) = guard.aliases.get(&addr) else {
            return E_INVALIDARG;
        };
        let Some(entry) = guard.entries.get_mut(&primary) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::all_headers_intact(entry) {
            return E_INVALIDARG;
        }
        let expected_addr = match expected {
            SourceInterfaceKind::MediaSource => (&*entry.hdr_source as *const GuestComHeader) as usize,
            SourceInterfaceKind::GetService => (&*entry.hdr_service as *const GuestComHeader) as usize,
            SourceInterfaceKind::SamiStyle => (&*entry.hdr_style as *const GuestComHeader) as usize,
        };
        if addr != expected_addr {
            return E_INVALIDARG;
        }
        let out_ptr = if iid == IID_IUnknown
            || iid == IID_IMFMediaEventGenerator
            || iid == IID_IMFMediaSource
        {
            (&*entry.hdr_source as *const GuestComHeader) as *mut c_void
        } else if iid == IID_IMFGetService {
            (&*entry.hdr_service as *const GuestComHeader) as *mut c_void
        } else if iid == IID_IMF_SAMI_STYLE {
            (&*entry.hdr_style as *const GuestComHeader) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        let Some(next) = entry.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        if inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some() {
            return E_POINTER;
        }
        entry.refs = next;
        drop(guard);
        ppv.write_unaligned(out_ptr);
        S_OK
    }

    unsafe fn query_sami_style_from_service(
        &self,
        service_this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || !writable_guest(ppv) {
            return E_POINTER;
        }
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        ppv.write_unaligned(null_mut());
        if iid != IID_IMF_SAMI_STYLE {
            return E_NOINTERFACE;
        }
        let addr = service_this as usize;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&primary) = guard.aliases.get(&addr) else {
            return E_INVALIDARG;
        };
        let Some(entry) = guard.entries.get_mut(&primary) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::all_headers_intact(entry) {
            return E_INVALIDARG;
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        if inaccessible(ppv as usize, std::mem::size_of::<*mut c_void>(), true).is_some() {
            return E_POINTER;
        }
        let out_ptr = (&*entry.hdr_style as *const GuestComHeader) as *mut c_void;
        entry.refs = next;
        drop(guard);
        ppv.write_unaligned(out_ptr);
        S_OK
    }
}

static LIVE_SAMI_PLUGINS: LazyLock<PrivateComTable<SamiPluginState>> =
    LazyLock::new(PrivateComTable::new);
static LIVE_CANCEL_COOKIES: LazyLock<PrivateComTable<SamiCancelCookieState>> =
    LazyLock::new(PrivateComTable::new);
static LIVE_OPEN_WORKERS: LazyLock<PrivateComTable<SamiOpenJob>> =
    LazyLock::new(PrivateComTable::new);
static LIVE_SAMI_SOURCES: LazyLock<SamiSourceTable> = LazyLock::new(SamiSourceTable::new);
static LIVE_SAMI_STREAMS: LazyLock<PrivateComTable<SamiStreamHandle>> =
    LazyLock::new(PrivateComTable::new);

// ============================================================================
// Checked Guest Memory & Executable Callback Validation Helpers
// ============================================================================

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_SAMI_PLUGINS.overlaps_any(addr, len)
        || LIVE_CANCEL_COOKIES.overlaps_any(addr, len)
        || LIVE_OPEN_WORKERS.overlaps_any(addr, len)
        || LIVE_SAMI_SOURCES.overlaps_any(addr, len)
        || LIVE_SAMI_STREAMS.overlaps_any(addr, len)
}

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    let addr = ptr as usize;
    let len = std::mem::size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn readable_bytes(ptr: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = ptr as usize;
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    writable_guest_bytes(ptr.cast::<u8>(), std::mem::size_of::<T>())
}

#[inline]
fn writable_guest_bytes(ptr: *mut u8, len: usize) -> bool {
    let addr = ptr as usize;
    !ptr.is_null()
        && addr.checked_add(len).is_some()
        && inaccessible(addr, len, true).is_none()
        && !overlaps_own_com_header(addr, len)
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable(ptr) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn write_checked<T>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if !writable_guest(ptr) {
        return Err(E_POINTER);
    }
    ptr.write_unaligned(value);
    Ok(())
}

unsafe fn read_guest_wide(ptr: *const u16, max_units: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    read_terminated_text(ptr as usize, true, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS | err::ERROR_INVALID_ADDRESS => E_POINTER,
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        _ => E_INVALIDARG,
    })
}

unsafe fn is_own_com_object(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let addr = obj as usize;
    if LIVE_SAMI_PLUGINS.contains(addr)
        || LIVE_CANCEL_COOKIES.contains(addr)
        || LIVE_OPEN_WORKERS.contains(addr)
        || LIVE_SAMI_SOURCES.contains(addr)
        || LIVE_SAMI_STREAMS.contains(addr)
        || async_extension(obj).is_some()
    {
        return true;
    }
    if readable_bytes(obj.cast::<u8>(), std::mem::size_of::<usize>()) {
        let vt = obj.cast::<*const usize>().read_unaligned();
        if vt == sami_plugin_vtable()
            || vt == cancel_cookie_vtable()
            || vt == open_worker_vtable()
            || vt == sami_source_vtable()
            || vt == sami_get_service_vtable()
            || vt == sami_style_vtable()
            || vt == sami_stream_vtable()
        {
            return true;
        }
    }
    false
}

unsafe fn validate_unknown_slots(obj: *mut c_void) -> Result<usize, HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    let add_ref_fn = validated_com_method(obj, 1)?;
    validated_com_method(obj, 2)?;
    Ok(add_ref_fn)
}

unsafe fn validate_optional_unknown(obj: *mut c_void) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Ok(());
    }
    let _ = validate_unknown_slots(obj)?;
    Ok(())
}

unsafe fn validate_async_callback(callback: *mut c_void) -> Result<usize, HRESULT> {
    if callback.is_null() {
        return Err(E_POINTER);
    }
    let add_ref_fn = validated_com_method(callback, 1)?;
    for slot in [2usize, 3, 4] {
        validated_com_method(callback, slot)?;
    }
    if is_own_com_object(callback) {
        return Err(E_INVALIDARG);
    }
    Ok(add_ref_fn)
}

unsafe fn validate_byte_stream_slots(stream: *mut c_void) -> Result<(), HRESULT> {
    if stream.is_null() {
        return Err(E_POINTER);
    }
    if is_own_com_object(stream) {
        return Err(E_INVALIDARG);
    }
    for slot in [0usize, 1, 2, 3, 4, 6, 7, 9] {
        validated_com_method(stream, slot)?;
    }
    Ok(())
}

unsafe fn safe_release_guest_com(ptr: *mut c_void) {
    if !ptr.is_null() {
        if let Ok(release_fn) = validated_com_method(ptr, 2) {
            let _ = crate::call_guest8(release_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

struct GuestComRef(*mut c_void);

unsafe impl Send for GuestComRef {}
unsafe impl Sync for GuestComRef {}

impl GuestComRef {
    unsafe fn retain_callback(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref_fn = validate_async_callback(ptr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_async_callback(ptr)?;
        Ok(guard)
    }

    unsafe fn retain_unknown(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref_fn = validate_unknown_slots(ptr)?;
        let _ = crate::call_guest8(add_ref_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        let _ = validate_unknown_slots(ptr)?;
        Ok(guard)
    }

    unsafe fn query_byte_stream(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if is_own_com_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let qi_fn = validated_com_method(ptr, 0)?;
        let mut bs_out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi_fn,
            ptr as u64,
            (&IID_IMFByteStream as *const Guid) as u64,
            (&mut bs_out as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if bs_out.is_null() {
            return Err(E_NOINTERFACE);
        }
        let guard = Self(bs_out);
        validate_byte_stream_slots(bs_out)?;
        Ok(guard)
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for GuestComRef {
    fn drop(&mut self) {
        unsafe {
            safe_release_guest_com(self.0);
        }
    }
}

unsafe fn pin_native_async_result(p_result: *mut c_void) -> Option<ComPtr> {
    if p_result.is_null() || async_extension(p_result).is_none() {
        return None;
    }
    let pinned = ComPtr::retain(p_result)?;
    if async_extension(pinned.as_ptr()).is_none() {
        return None;
    }
    Some(pinned)
}

struct PendingAsyncPermit;

impl PendingAsyncPermit {
    fn acquire() -> Result<Self, HRESULT> {
        PENDING_ASYNC_OPS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur < MAX_PENDING_ASYNC_OPS {
                    Some(cur + 1)
                } else {
                    None
                }
            })
            .map_err(|_| E_OUTOFMEMORY)?;
        Ok(Self)
    }
}

impl Drop for PendingAsyncPermit {
    fn drop(&mut self) {
        PENDING_ASYNC_OPS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Rejects any remote/network URL hint (`http:`, `https:`, `rtsp:`, `mms:`,
/// UNC `\\server\share`, or `file://remote/...`). Local paths and `file:///`
/// hints (or empty/null URLs) are accepted without touching the network.
fn reject_network_url_hint(url: &str) -> Result<(), HRESULT> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(r"\\") || lower.starts_with("//") {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }
    if let Some(after_file) = lower.strip_prefix("file:") {
        if let Some(rest) = after_file
            .strip_prefix("//")
            .or_else(|| after_file.strip_prefix(r"\\"))
        {
            let is_local_slash = (rest.starts_with('/') || rest.starts_with('\\'))
                && rest
                    .get(1..)
                    .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'));
            let is_localhost = rest.get(..10).is_some_and(|s| {
                s[..9].eq_ignore_ascii_case("localhost")
                    && matches!(s.as_bytes()[9], b'/' | b'\\')
                    && rest
                        .get(10..)
                        .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'))
            });
            let is_drive = rest.as_bytes().len() >= 2
                && rest.as_bytes()[0].is_ascii_alphabetic()
                && rest.as_bytes()[1] == b':';
            if !is_local_slash && !is_localhost && !is_drive {
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
        }
        return Ok(());
    }
    // Reject any non-drive scheme (e.g. http:, https:, rtsp:, mms:, ftp:).
    let is_drive = trimmed.as_bytes().len() >= 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':';
    if !is_drive {
        if let Some(head) = trimmed.split(['/', '\\']).next() {
            if head.contains(':') {
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
        }
    }
    Ok(())
}

// ============================================================================
// Pure-Rust Bounded SAMI Parser (Matches Retail CSAMIInterpreter)
// ============================================================================

#[derive(Clone, Debug)]
struct SamiStyleDef {
    selector: String,
    friendly_name: String,
    css_body: String,
}

#[derive(Clone, Debug)]
struct SamiCue {
    start_ms: u64,
    text: String,
}

#[derive(Clone, Debug)]
struct SamiStreamDef {
    class_name: String,
    css_body: String,
    lang: Option<String>,
    friendly_name: Option<String>,
    cues: Vec<SamiCue>,
    sources: Vec<SamiCue>,
}

#[derive(Clone, Debug)]
struct ParsedSami {
    base_p_style: String,
    source_style: String,
    styles: Vec<SamiStyleDef>,
    streams: Vec<SamiStreamDef>,
    duration_ms: u64,
}

/// Mirrors retail `CSAMIMediaSource::FindValueInStyle` (`0x1801198f8`):
/// finds a `key: value;` property inside a CSS declaration block (case-insensitive).
fn find_value_in_style(css: &str, key: &str) -> Option<String> {
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(key) {
            let cleaned = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Mirrors retail `CSAMIMediaSource::FindFriendlyNameOfStyle` (`0x1801195c8`):
/// uses CSS `Name:` property when present, falling back to the style selector.
fn friendly_name_of_style(css: &str, selector: &str) -> String {
    find_value_in_style(css, "Name").unwrap_or_else(|| selector.to_string())
}

fn find_ascii_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || from + n.len() > h.len() {
        return None;
    }
    for i in from..=h.len() - n.len() {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

fn extract_tag_attr(tag_attrs: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &tag_attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let vstart = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let s = &tag_attrs[vstart..i];
                if i < bytes.len() {
                    i += 1;
                }
                s
            } else {
                let vstart = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &tag_attrs[vstart..i]
            };
            if name.eq_ignore_ascii_case(attr_name) {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

fn parse_style_block(
    style_text: &str,
    base_p_style: &mut String,
    source_style: &mut String,
    styles: &mut Vec<SamiStyleDef>,
    streams: &mut Vec<SamiStreamDef>,
) {
    // Strip HTML comment markers frequently wrapped around SAMI `<STYLE>` rules.
    let mut cleaned = style_text.trim();
    if let Some(rest) = cleaned.strip_prefix("<!--") {
        cleaned = rest;
    }
    if let Some(rest) = cleaned.strip_suffix("-->") {
        cleaned = rest;
    }

    let bytes = cleaned.as_bytes();
    let mut i = 0;
    let mut rules_seen = 0usize;
    while i < bytes.len() && rules_seen < MAX_SAMI_RULES {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Skip C-style `/* ... */` comments if present.
        if bytes[i..].starts_with(b"/*") {
            if let Some(end) = cleaned[i + 2..].find("*/") {
                i = i + 2 + end + 2;
                continue;
            } else {
                break;
            }
        }
        let Some(open_rel) = cleaned[i..].find('{') else {
            break;
        };
        let sel = cleaned[i..i + open_rel].trim();
        let body_start = i + open_rel + 1;
        let Some(close_rel) = cleaned[body_start..].find('}') else {
            break;
        };
        let body = cleaned[body_start..body_start + close_rel]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        i = body_start + close_rel + 1;
        rules_seen += 1;

        if sel.is_empty() {
            continue;
        }
        if sel.eq_ignore_ascii_case("P") {
            *base_p_style = body;
        } else if let Some(cls) = sel.strip_prefix('.') {
            let cls = cls.trim();
            if !cls.is_empty() && streams.len() < MAX_SAMI_STREAMS {
                if !streams
                    .iter()
                    .any(|s| s.class_name.eq_ignore_ascii_case(cls))
                {
                    let lang = find_value_in_style(&body, "lang");
                    let friendly_name = find_value_in_style(&body, "Name");
                    streams.push(SamiStreamDef {
                        class_name: cls.to_string(),
                        css_body: body,
                        lang,
                        friendly_name,
                        cues: Vec::new(),
                        sources: Vec::new(),
                    });
                }
            }
        } else if let Some(id_name) = sel.strip_prefix('#') {
            let id_name = id_name.trim();
            if id_name.eq_ignore_ascii_case("Source") {
                *source_style = body;
            } else if !id_name.is_empty() && styles.len() < MAX_SAMI_STYLES {
                if !styles
                    .iter()
                    .any(|s| s.selector.eq_ignore_ascii_case(id_name))
                {
                    let friendly_name = friendly_name_of_style(&body, id_name);
                    styles.push(SamiStyleDef {
                        selector: id_name.to_string(),
                        friendly_name,
                        css_body: body,
                    });
                }
            }
        }
    }
}

fn parse_sami(raw: &[u8]) -> Result<ParsedSami, HRESULT> {
    if raw.len() < SAMI_SIGNATURE.len() {
        return Err(MF_E_CANNOT_PARSE_BYTESTREAM);
    }
    if &raw[..SAMI_SIGNATURE.len()] != SAMI_SIGNATURE {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    if raw.len() > MAX_SAMI_FILE_BYTES {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let text = String::from_utf8_lossy(raw);

    let mut base_p_style = String::new();
    let mut source_style = String::new();
    let mut styles: Vec<SamiStyleDef> = Vec::new();
    let mut streams: Vec<SamiStreamDef> = Vec::new();

    // Parse all `<STYLE ...>...</STYLE>` blocks.
    let mut scan = 0usize;
    while let Some(st_open) = find_ascii_ci(&text, "<style", scan) {
        let Some(tag_end_rel) = text[st_open..].find('>') else {
            break;
        };
        let content_start = st_open + tag_end_rel + 1;
        let Some(st_close) = find_ascii_ci(&text, "</style>", content_start) else {
            break;
        };
        parse_style_block(
            &text[content_start..st_close],
            &mut base_p_style,
            &mut source_style,
            &mut styles,
            &mut streams,
        );
        scan = st_close + "</style>".len();
    }

    // Locate `<BODY ...>...</BODY>` (or scan entire document after `<SAMI>`).
    let (body_start, body_end) = if let Some(b_open) = find_ascii_ci(&text, "<body", 0) {
        let Some(gt) = text[b_open..].find('>') else {
            return Err(MF_E_INVALID_FILE_FORMAT);
        };
        let start = b_open + gt + 1;
        let end = find_ascii_ci(&text, "</body>", start).unwrap_or(text.len());
        (start, end)
    } else {
        let end = find_ascii_ci(&text, "</sami>", SAMI_SIGNATURE.len()).unwrap_or(text.len());
        (SAMI_SIGNATURE.len(), end)
    };

    let body = &text[body_start..body_end];
    let body_bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut current_sync_ms: Option<u64> = None;
    let mut max_sync_ms: u64 = 0;

    // Pending `<P ...>` state while accumulating inline caption text.
    struct ActivePara {
        stream_idx: usize,
        is_source: bool,
        start_ms: u64,
        text: String,
    }
    let mut active_para: Option<ActivePara> = None;

    let flush_para = |active: &mut Option<ActivePara>, streams: &mut Vec<SamiStreamDef>| {
        if let Some(para) = active.take() {
            let trimmed = para.text.trim().to_string();
            if let Some(stream) = streams.get_mut(para.stream_idx) {
                if para.is_source {
                    if stream.sources.len() < MAX_SAMI_SOURCES_PER_STREAM {
                        stream.sources.push(SamiCue {
                            start_ms: para.start_ms,
                            text: trimmed,
                        });
                    }
                } else if stream.cues.len() < MAX_SAMI_CAPTIONS_PER_STREAM {
                    stream.cues.push(SamiCue {
                        start_ms: para.start_ms,
                        text: trimmed,
                    });
                }
            }
        }
    };

    while pos < body_bytes.len() {
        if body_bytes[pos] == b'<' {
            // Skip HTML comments `<!-- ... -->`.
            if body[pos..].starts_with("<!--") {
                if let Some(end_rel) = body[pos + 4..].find("-->") {
                    pos = pos + 4 + end_rel + 3;
                    continue;
                } else {
                    break;
                }
            }
            let Some(gt_rel) = body[pos..].find('>') else {
                break;
            };
            let raw_tag = &body[pos + 1..pos + gt_rel];
            pos = pos + gt_rel + 1;

            let trimmed_tag = raw_tag.trim();
            let is_closing = trimmed_tag.starts_with('/');
            let name_src = trimmed_tag.trim_start_matches('/').trim_start();
            let name_end = name_src
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(name_src.len());
            let tag_name = &name_src[..name_end];
            let tag_attrs = &name_src[name_end..];

            if !is_closing && tag_name.eq_ignore_ascii_case("SYNC") {
                flush_para(&mut active_para, &mut streams);
                if let Some(start_str) = extract_tag_attr(tag_attrs, "Start") {
                    if let Ok(ms) = start_str.parse::<u64>() {
                        current_sync_ms = Some(ms);
                        max_sync_ms = max_sync_ms.max(ms);
                    }
                }
            } else if is_closing && tag_name.eq_ignore_ascii_case("SYNC") {
                flush_para(&mut active_para, &mut streams);
            } else if !is_closing && tag_name.eq_ignore_ascii_case("P") {
                flush_para(&mut active_para, &mut streams);
                if let Some(start_ms) = current_sync_ms {
                    let class_attr = extract_tag_attr(tag_attrs, "Class");
                    let id_attr = extract_tag_attr(tag_attrs, "ID");
                    let is_source = id_attr
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case("Source"));

                    let stream_idx = if let Some(ref cls) = class_attr {
                        if let Some(idx) = streams
                            .iter()
                            .position(|s| s.class_name.eq_ignore_ascii_case(cls))
                        {
                            idx
                        } else if streams.len() < MAX_SAMI_STREAMS {
                            let idx = streams.len();
                            streams.push(SamiStreamDef {
                                class_name: cls.clone(),
                                css_body: String::new(),
                                lang: None,
                                friendly_name: None,
                                cues: Vec::new(),
                                sources: Vec::new(),
                            });
                            idx
                        } else {
                            continue;
                        }
                    } else {
                        if streams.is_empty() {
                            streams.push(SamiStreamDef {
                                class_name: String::new(),
                                css_body: String::new(),
                                lang: None,
                                friendly_name: None,
                                cues: Vec::new(),
                                sources: Vec::new(),
                            });
                        }
                        0
                    };
                    active_para = Some(ActivePara {
                        stream_idx,
                        is_source,
                        start_ms,
                        text: String::new(),
                    });
                }
            } else if is_closing && tag_name.eq_ignore_ascii_case("P") {
                flush_para(&mut active_para, &mut streams);
            } else if let Some(ref mut para) = active_para {
                // Preserve inline formatting tags (e.g. `<BR>`, `<I>`, `</I>`) inside caption text.
                if para.text.len() + raw_tag.len() + 2 <= MAX_SAMPLE_BYTES {
                    para.text.push('<');
                    para.text.push_str(raw_tag);
                    para.text.push('>');
                }
            }
        } else {
            let next_lt = body[pos..].find('<').map_or(body.len(), |r| pos + r);
            if let Some(ref mut para) = active_para {
                let chunk = &body[pos..next_lt];
                let remaining = MAX_SAMPLE_BYTES.saturating_sub(para.text.len());
                if remaining > 0 {
                    let take = chunk.len().min(remaining);
                    // Ensure valid UTF-8 boundary when truncating.
                    let mut end = take;
                    while end > 0 && !chunk.is_char_boundary(end) {
                        end -= 1;
                    }
                    para.text.push_str(&chunk[..end]);
                }
            }
            pos = next_lt;
        }
    }
    flush_para(&mut active_para, &mut streams);

    // Keep only streams that received at least one `<SYNC>` cue (matching retail
    // `CSAMIInterpreter` stream creation).
    streams.retain(|s| !s.cues.is_empty());
    if streams.is_empty() {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }

    for stream in &mut streams {
        stream.cues.sort_by_key(|c| c.start_ms);
        stream.sources.sort_by_key(|c| c.start_ms);
        if let Some(last) = stream.cues.last() {
            max_sync_ms = max_sync_ms.max(last.start_ms);
        }
    }

    Ok(ParsedSami {
        base_p_style,
        source_style,
        styles,
        streams,
        duration_ms: max_sync_ms,
    })
}

/// Encodes `MF_PD_SAMI_STYLELIST` blob matching retail `CSAMIMediaSource::OnPopulatePD`
/// (`mfsrcsnk.dll` `0x18011b846`..`0x18011c066`) and Microsoft Learn:
/// `[u32 count]` followed for each style by `[u32 cbBytesWithNul][UTF-16LE + NUL]`.
fn encode_sami_stylelist_blob(styles: &[SamiStyleDef]) -> Vec<u8> {
    let mut blob = Vec::new();
    blob.extend_from_slice(&(styles.len() as u32).to_le_bytes());
    for style in styles {
        let units: Vec<u16> = style.friendly_name.encode_utf16().chain([0]).collect();
        let cb = (units.len() * 2) as u32;
        blob.extend_from_slice(&cb.to_le_bytes());
        for u in units {
            blob.extend_from_slice(&u.to_le_bytes());
        }
    }
    blob
}

/// Formats a SAMI caption sample payload matching retail
/// `CSAMIMediaSource::OnSamplesNeeded` (`mfsrcsnk.dll` `0x18011d8f1`..`0x18011dbc9`):
/// optional `<P STYLE="%s %s %s">source</P>` followed by
/// `<P STYLE="%s %s %s">caption</P>` and trailing NUL byte (`0x00`).
fn format_sami_sample(
    parsed: &ParsedSami,
    stream_idx: usize,
    cue_idx: usize,
    selected_style: Option<usize>,
) -> Vec<u8> {
    let stream = &parsed.streams[stream_idx];
    let cue = &stream.cues[cue_idx];
    let selected_css = selected_style
        .and_then(|idx| parsed.styles.get(idx))
        .map_or("", |s| s.css_body.as_str());

    let mut out = String::new();
    // Active speaker/source text at or before this cue's start timestamp.
    if let Some(src_cue) = stream
        .sources
        .iter()
        .rev()
        .find(|s| s.start_ms <= cue.start_ms)
    {
        out.push_str("<P STYLE=\"");
        out.push_str(&parsed.base_p_style);
        out.push(' ');
        out.push_str(&stream.css_body);
        out.push(' ');
        out.push_str(&parsed.source_style);
        out.push_str("\">");
        out.push_str(&src_cue.text);
        out.push_str("</P>");
    }

    out.push_str("<P STYLE=\"");
    out.push_str(&parsed.base_p_style);
    out.push(' ');
    out.push_str(&stream.css_body);
    out.push(' ');
    out.push_str(selected_css);
    out.push_str("\">");
    out.push_str(&cue.text);
    out.push_str("</P>");

    let mut bytes = out.into_bytes();
    if bytes.len() >= MAX_SAMPLE_BYTES {
        bytes.truncate(MAX_SAMPLE_BYTES - 1);
    }
    bytes.push(0); // Retail NUL terminator included in SetCurrentLength.
    bytes
}

// ============================================================================
// CSAMIMediaSource & CSAMIMediaStream
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourcePhase {
    Stopped,
    Started,
    Paused,
    Shutdown,
}

#[derive(Default)]
struct StreamRuntimeState {
    selected: bool,
    announced: bool,
    cue_index: usize,
    discontinuity: bool,
    eos: bool,
}

struct SourceRuntimeState {
    phase: SourcePhase,
    selected_style: Option<usize>,
    streams: Vec<StreamRuntimeState>,
}

struct SamiStreamData {
    id: u32,
    descriptor: ComPtr,
    events: ComPtr,
}

struct SamiSourceState {
    parsed: ParsedSami,
    duration_hns: i64,
    descriptor: ComPtr,
    events: ComPtr,
    streams: Vec<SamiStreamData>,
    runtime: Mutex<SourceRuntimeState>,
}

struct SamiStreamHandle {
    source_primary: usize,
    source: Arc<SamiSourceState>,
    stream_index: usize,
}

impl Drop for SamiStreamHandle {
    fn drop(&mut self) {
        unsafe {
            let dropped = LIVE_SAMI_SOURCES.release_primary(self.source_primary);
            drop(dropped);
        }
    }
}

fn time_variant_i8(position_hns: i64) -> [u8; PROPVARIANT_SIZE] {
    let mut pv = [0u8; PROPVARIANT_SIZE];
    pv[0..2].copy_from_slice(&VT_I8.to_le_bytes());
    pv[8..16].copy_from_slice(&position_hns.to_le_bytes());
    pv
}

unsafe fn queue_event_var(
    queue: &ComPtr,
    met: u32,
    ext: *const Guid,
    status: HRESULT,
    value: *const u8,
) -> HRESULT {
    com_call_slot_raw(
        queue.as_ptr(),
        7,
        &[met as u64, ext as u64, status as u32 as u64, value as u64],
    )
    .map_or(E_UNEXPECTED, |hr| hr as HRESULT)
}

unsafe fn queue_event_unk(
    queue: &ComPtr,
    met: u32,
    ext: *const Guid,
    status: HRESULT,
    unk: *mut c_void,
) -> HRESULT {
    com_call_slot_raw(
        queue.as_ptr(),
        8,
        &[met as u64, ext as u64, status as u32 as u64, unk as u64],
    )
    .map_or(E_UNEXPECTED, |hr| hr as HRESULT)
}

unsafe fn build_sami_media_source(parsed: ParsedSami) -> Result<ComPtr, HRESULT> {
    let mut stream_entries = Vec::with_capacity(parsed.streams.len());
    let mut raw_descriptors = Vec::with_capacity(parsed.streams.len());

    for (idx, stream_def) in parsed.streams.iter().enumerate() {
        let stream_id = idx as u32;
        let mt = receive_com(|out| MFCreateMediaType(out))?;
        check_hr(com_call_slot(
            mt.as_ptr(),
            24,
            &MF_MT_MAJOR_TYPE as *const Guid as u64,
            &MF_MEDIA_TYPE_SAMI as *const Guid as u64,
            0,
        ))?;
        check_hr(com_call_slot(
            mt.as_ptr(),
            21,
            &MF_MT_ALL_SAMPLES_INDEPENDENT as *const Guid as u64,
            1,
            0,
        ))?;

        let sd = receive_com(|out| MFCreateStreamDescriptor(stream_id, 1, &mt.as_ptr(), out))?;
        let handler = receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as u64, 0, 0))?;
        check_hr(com_call_slot(
            handler.as_ptr(),
            6,
            mt.as_usize() as u64,
            0,
            0,
        ))?;

        if let Some(ref lang) = stream_def.lang {
            let wide: Vec<u16> = lang.encode_utf16().chain([0]).collect();
            check_hr(com_call_slot(
                sd.as_ptr(),
                25,
                &MF_SD_LANGUAGE as *const Guid as u64,
                wide.as_ptr() as u64,
                0,
            ))?;
        }
        if let Some(ref name) = stream_def.friendly_name {
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            check_hr(com_call_slot(
                sd.as_ptr(),
                25,
                &MF_SD_SAMI_LANGUAGE as *const Guid as u64,
                wide.as_ptr() as u64,
                0,
            ))?;
        }

        let events = receive_com(|out| MFCreateEventQueue(out))?;
        raw_descriptors.push(sd.as_ptr());
        stream_entries.push(SamiStreamData {
            id: stream_id,
            descriptor: sd,
            events,
        });
    }

    let pd = receive_com(|out| {
        MFCreatePresentationDescriptor(
            raw_descriptors.len() as u32,
            raw_descriptors.as_ptr(),
            out,
        )
    })?;
    // Retail `OnSelectDefaultStreamsInPresentationDescriptor` (0x18011eaa2):
    // selects stream 0 by default.
    check_hr(com_call_slot(pd.as_ptr(), 35, 0, 0, 0))?;

    let duration_u64 = parsed
        .duration_ms
        .saturating_mul(HNS_PER_MS)
        .min(i64::MAX as u64);
    check_hr(com_call_slot(
        pd.as_ptr(),
        22,
        &MF_PD_DURATION as *const Guid as u64,
        duration_u64,
        0,
    ))?;

    let style_blob = encode_sami_stylelist_blob(&parsed.styles);
    check_hr(com_call_slot(
        pd.as_ptr(),
        26,
        &MF_PD_SAMI_STYLELIST as *const Guid as u64,
        style_blob.as_ptr() as u64,
        style_blob.len() as u64,
    ))?;

    let source_events = receive_com(|out| MFCreateEventQueue(out))?;
    // Retail `OnReadEntireFile` (0x18011d0b1): initial style is index 0 when
    // styles exist, else unselected (`-1`).
    let initial_style = (!parsed.styles.is_empty()).then_some(0);
    let stream_states = (0..stream_entries.len())
        .map(|_| StreamRuntimeState::default())
        .collect();

    let state = Arc::new(SamiSourceState {
        parsed,
        duration_hns: duration_u64 as i64,
        descriptor: pd,
        events: source_events,
        streams: stream_entries,
        runtime: Mutex::new(SourceRuntimeState {
            phase: SourcePhase::Stopped,
            selected_style: initial_style,
            streams: stream_states,
        }),
    });
    let raw = LIVE_SAMI_SOURCES.alloc(state)?;
    ComPtr::from_raw(raw).ok_or(E_UNEXPECTED)
}

unsafe fn alloc_stream_wrapper(
    source_primary: usize,
    source: &Arc<SamiSourceState>,
    stream_index: usize,
) -> Result<*mut c_void, HRESULT> {
    if !LIVE_SAMI_SOURCES.add_ref_primary(source_primary) {
        return Err(MF_E_SHUTDOWN);
    }
    let handle = Arc::new(SamiStreamHandle {
        source_primary,
        source: Arc::clone(source),
        stream_index,
    });
    LIVE_SAMI_STREAMS.alloc(sami_stream_vtable(), handle)
}

unsafe fn validate_start_pd(
    source: &SamiSourceState,
    pd: *mut c_void,
) -> Result<Vec<bool>, HRESULT> {
    if pd.is_null() {
        return Err(E_POINTER);
    }
    if is_own_com_object(pd) {
        return Err(E_INVALIDARG);
    }
    let get_count_fn = validated_com_method(pd, 33)?;
    let get_by_idx_fn = validated_com_method(pd, 34)?;
    let mut count = 0u32;
    check_hr(crate::call_guest8(
        get_count_fn,
        pd as u64,
        (&mut count as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    if count as usize != source.streams.len() {
        return Err(E_INVALIDARG);
    }
    let mut selected = Vec::with_capacity(count as usize);
    for (i, stream) in source.streams.iter().enumerate() {
        let mut flag = 0i32;
        let mut sd_raw: *mut c_void = null_mut();
        check_hr(crate::call_guest8(
            get_by_idx_fn,
            pd as u64,
            i as u64,
            (&mut flag as *mut i32) as u64,
            (&mut sd_raw as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT)?;
        if sd_raw.is_null() {
            return Err(E_INVALIDARG);
        }
        let sd = GuestComRef(sd_raw);
        let get_id_fn = validated_com_method(sd.as_ptr(), 33)?;
        let mut id = 0u32;
        check_hr(crate::call_guest8(
            get_id_fn,
            sd.as_ptr() as u64,
            (&mut id as *mut u32) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT)?;
        if id != stream.id {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        selected.push(flag != 0);
    }
    if !selected.iter().any(|&v| v) {
        return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
    }
    Ok(selected)
}

fn seek_cue_index(stream_def: &SamiStreamDef, target_hns: i64) -> usize {
    if target_hns <= 0 {
        return 0;
    }
    let target_ms = (target_hns as u64) / HNS_PER_MS;
    // First cue starting at or after target_ms; if a cue spans target_ms, start at it.
    let pos = stream_def
        .cues
        .partition_point(|c| c.start_ms <= target_ms);
    if pos == 0 {
        0
    } else if pos < stream_def.cues.len() {
        pos - 1
    } else {
        // Past or at last cue start timestamp.
        stream_def.cues.len().saturating_sub(1)
    }
}

// --- CSAMIMediaSource primary interface (IMFMediaSource, 13 slots) ---

unsafe extern "win64" fn sami_source_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_SAMI_SOURCES.query_interface(this, SourceInterfaceKind::MediaSource, riid, ppv)
}

unsafe extern "win64" fn sami_source_add_ref(this: *mut c_void) -> u32 {
    LIVE_SAMI_SOURCES.add_ref(this, SourceInterfaceKind::MediaSource)
}

unsafe extern "win64" fn sami_source_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SAMI_SOURCES.release(this, SourceInterfaceKind::MediaSource);
    drop(dropped);
    refs
}

unsafe extern "win64" fn sami_source_get_event(
    this: *mut c_void,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() || write_checked(pp_event, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    let mut ev_local: *mut c_void = null_mut();
    let hr = com_call_slot(
        state.events.as_ptr(),
        3,
        dw_flags as u64,
        (&mut ev_local as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_event, ev_local).is_err() {
        safe_release_guest_com(ev_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_source_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    let cb = match GuestComRef::retain_callback(p_callback) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let st = if punk_state.is_null() {
        None
    } else {
        match GuestComRef::retain_unknown(punk_state) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let st_ptr = st.as_ref().map_or(null_mut(), GuestComRef::as_ptr);
    com_call_slot(state.events.as_ptr(), 4, cb.as_ptr() as u64, st_ptr as u64, 0)
}

unsafe extern "win64" fn sami_source_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() || write_checked(pp_event, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    let Some(pinned_res) = pin_native_async_result(p_result) else {
        return E_INVALIDARG;
    };
    let mut ev_local: *mut c_void = null_mut();
    let hr = com_call_slot(
        state.events.as_ptr(),
        5,
        pinned_res.as_ptr() as u64,
        (&mut ev_local as *mut *mut c_void) as u64,
        0,
    );
    drop(pinned_res);
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_event, ev_local).is_err() {
        safe_release_guest_com(ev_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_source_queue_event(
    this: *mut c_void,
    met: u32,
    guid_extended: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    let ext = match read_guest_guid(guid_extended) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !pv_value.is_null() && !readable_bytes(pv_value, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    queue_event_var(&state.events, met, &ext, hr_status, pv_value)
}

unsafe extern "win64" fn sami_source_get_characteristics(
    this: *mut c_void,
    pdw_characteristics: *mut u32,
) -> HRESULT {
    if pdw_characteristics.is_null() || !writable_guest(pdw_characteristics) {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    if state.runtime.lock().unwrap_or_else(|e| e.into_inner()).phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    if write_checked(
        pdw_characteristics,
        MFMEDIASOURCE_CAN_SEEK | MFMEDIASOURCE_CAN_PAUSE,
    )
    .is_err()
    {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_source_create_pd(
    this: *mut c_void,
    pp_pd: *mut *mut c_void,
) -> HRESULT {
    if pp_pd.is_null() || write_checked(pp_pd, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    if state.runtime.lock().unwrap_or_else(|e| e.into_inner()).phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let mut pd_local: *mut c_void = null_mut();
    let hr = com_call_slot(
        state.descriptor.as_ptr(),
        37,
        (&mut pd_local as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_pd, pd_local).is_err() {
        safe_release_guest_com(pd_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_source_start(
    this: *mut c_void,
    p_pd: *mut c_void,
    pguid_time_format: *const Guid,
    pvar_start_pos: *const u8,
) -> HRESULT {
    let Some((primary, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource)
    else {
        return E_INVALIDARG;
    };
    if p_pd.is_null() || pvar_start_pos.is_null() {
        return E_POINTER;
    }
    if !readable_bytes(pvar_start_pos, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    if !pguid_time_format.is_null() {
        let fmt = match read_guest_guid(pguid_time_format) {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        if fmt != Guid::ZERO {
            return MF_E_UNSUPPORTED_TIME_FORMAT;
        }
    }
    let vt = pvar_start_pos.cast::<u16>().read_unaligned();
    let target = match vt {
        VT_EMPTY => None,
        VT_I8 => {
            let ts = pvar_start_pos.add(8).cast::<i64>().read_unaligned();
            if ts < 0 || ts > state.duration_hns {
                return MF_E_INVALID_POSITION;
            }
            Some(ts)
        }
        _ => return MF_E_INVALID_POSITION,
    };

    if state.runtime.lock().unwrap_or_else(|e| e.into_inner()).phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let selected = match validate_start_pd(&state, p_pd) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let (updates, is_seek, actual_pos) = {
        let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        let was_stopped = rt.phase == SourcePhase::Stopped;
        let current = target.unwrap_or_else(|| {
            if was_stopped {
                return 0;
            }
            rt.streams
                .iter()
                .enumerate()
                .filter(|(_, s)| s.selected && !s.eos)
                .filter_map(|(i, s)| {
                    state.parsed.streams[i]
                        .cues
                        .get(s.cue_index)
                        .map(|c| c.start_ms.saturating_mul(HNS_PER_MS).min(i64::MAX as u64) as i64)
                })
                .min()
                .unwrap_or(0)
        });
        let mut updates = Vec::new();
        for (i, st) in rt.streams.iter_mut().enumerate() {
            if !selected[i] {
                st.selected = false;
                continue;
            }
            if was_stopped || target.is_some() || !st.selected {
                st.cue_index = seek_cue_index(&state.parsed.streams[i], current);
                st.discontinuity = true;
                st.eos = false;
            }
            let stream_time = state.parsed.streams[i]
                .cues
                .get(st.cue_index)
                .map_or(state.duration_hns, |c| {
                    c.start_ms.saturating_mul(HNS_PER_MS).min(i64::MAX as u64) as i64
                });
            updates.push((i, !st.announced, stream_time));
            st.selected = true;
            st.announced = true;
        }
        rt.phase = SourcePhase::Started;
        (updates, !was_stopped && target.is_some(), current)
    };

    for (idx, is_new, stream_time) in updates {
        let stream_ptr = match alloc_stream_wrapper(primary, &state, idx) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let hr = queue_event_unk(
            &state.events,
            if is_new {
                ME_NEW_STREAM
            } else {
                ME_UPDATED_STREAM
            },
            &Guid::ZERO,
            S_OK,
            stream_ptr,
        );
        // Event queue retained its own reference; drop our temporary creation ref.
        let (_, dropped) = LIVE_SAMI_STREAMS.release(stream_ptr);
        drop(dropped);
        if hr < 0 {
            return hr;
        }
        let tv = time_variant_i8(stream_time);
        let hr = queue_event_var(
            &state.streams[idx].events,
            if is_seek {
                ME_STREAM_SEEKED
            } else {
                ME_STREAM_STARTED
            },
            &Guid::ZERO,
            S_OK,
            tv.as_ptr(),
        );
        if hr < 0 {
            return hr;
        }
    }

    let tv = time_variant_i8(actual_pos);
    queue_event_var(
        &state.events,
        if is_seek {
            ME_SOURCE_SEEKED
        } else {
            ME_SOURCE_STARTED
        },
        &Guid::ZERO,
        S_OK,
        tv.as_ptr(),
    )
}

unsafe fn change_source_phase(
    this: *mut c_void,
    next: SourcePhase,
    stream_ev: u32,
    source_ev: u32,
) -> HRESULT {
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    let active_streams = {
        let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if next == SourcePhase::Paused && rt.phase != SourcePhase::Started {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        rt.phase = next;
        rt.streams
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (s.selected && s.announced).then_some(i))
            .collect::<Vec<_>>()
    };
    for idx in active_streams {
        let hr = queue_event_var(&state.streams[idx].events, stream_ev, &Guid::ZERO, S_OK, null());
        if hr < 0 {
            return hr;
        }
    }
    queue_event_var(&state.events, source_ev, &Guid::ZERO, S_OK, null())
}

unsafe extern "win64" fn sami_source_stop(this: *mut c_void) -> HRESULT {
    change_source_phase(
        this,
        SourcePhase::Stopped,
        ME_STREAM_STOPPED,
        ME_SOURCE_STOPPED,
    )
}

unsafe extern "win64" fn sami_source_pause(this: *mut c_void) -> HRESULT {
    change_source_phase(
        this,
        SourcePhase::Paused,
        ME_STREAM_PAUSED,
        ME_SOURCE_PAUSED,
    )
}

unsafe extern "win64" fn sami_source_shutdown(this: *mut c_void) -> HRESULT {
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::MediaSource) else {
        return E_INVALIDARG;
    };
    {
        let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.phase = SourcePhase::Shutdown;
    }
    let _ = com_call_slot(state.events.as_ptr(), 9, 0, 0, 0);
    for stream in &state.streams {
        let _ = com_call_slot(stream.events.as_ptr(), 9, 0, 0, 0);
    }
    S_OK
}

fn sami_source_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            sami_source_qi as *const () as usize,
            sami_source_add_ref as *const () as usize,
            sami_source_release as *const () as usize,
            sami_source_get_event as *const () as usize,
            sami_source_begin_get_event as *const () as usize,
            sami_source_end_get_event as *const () as usize,
            sami_source_queue_event as *const () as usize,
            sami_source_get_characteristics as *const () as usize,
            sami_source_create_pd as *const () as usize,
            sami_source_start as *const () as usize,
            sami_source_stop as *const () as usize,
            sami_source_pause as *const () as usize,
            sami_source_shutdown as *const () as usize,
        ]
    })
}

// --- CSAMIMediaSource IMFGetService (4 slots) ---

unsafe extern "win64" fn sami_get_service_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_SAMI_SOURCES.query_interface(this, SourceInterfaceKind::GetService, riid, ppv)
}

unsafe extern "win64" fn sami_get_service_add_ref(this: *mut c_void) -> u32 {
    LIVE_SAMI_SOURCES.add_ref(this, SourceInterfaceKind::GetService)
}

unsafe extern "win64" fn sami_get_service_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SAMI_SOURCES.release(this, SourceInterfaceKind::GetService);
    drop(dropped);
    refs
}

unsafe extern "win64" fn sami_get_service_get(
    this: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !writable_guest(ppv) {
        return E_POINTER;
    }
    let service = match read_guest_guid(guid_service) {
        Ok(g) => g,
        Err(hr) => {
            ppv.write_unaligned(null_mut());
            return hr;
        }
    };
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv.write_unaligned(null_mut());
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::GetService) else {
        return E_INVALIDARG;
    };
    if state.runtime.lock().unwrap_or_else(|e| e.into_inner()).phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    if service != MF_SAMI_SERVICE {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    LIVE_SAMI_SOURCES.query_sami_style_from_service(this, &iid, ppv)
}

fn sami_get_service_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            sami_get_service_qi as *const () as usize,
            sami_get_service_add_ref as *const () as usize,
            sami_get_service_release as *const () as usize,
            sami_get_service_get as *const () as usize,
        ]
    })
}

// --- CSAMIMediaSource IMFSAMIStyle (7 slots, mfsrcsnk.dll 0x1801897f0) ---

unsafe extern "win64" fn sami_style_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_SAMI_SOURCES.query_interface(this, SourceInterfaceKind::SamiStyle, riid, ppv)
}

unsafe extern "win64" fn sami_style_add_ref(this: *mut c_void) -> u32 {
    LIVE_SAMI_SOURCES.add_ref(this, SourceInterfaceKind::SamiStyle)
}

unsafe extern "win64" fn sami_style_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SAMI_SOURCES.release(this, SourceInterfaceKind::SamiStyle);
    drop(dropped);
    refs
}

unsafe extern "win64" fn sami_style_get_count(this: *mut c_void, pdw_count: *mut u32) -> HRESULT {
    if pdw_count.is_null() || !writable_guest(pdw_count) {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::SamiStyle) else {
        return E_INVALIDARG;
    };
    let count = state.parsed.styles.len() as u32;
    if write_checked(pdw_count, count).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_style_get_styles(
    this: *mut c_void,
    p_propvar: *mut u8,
) -> HRESULT {
    if p_propvar.is_null() || !writable_guest_bytes(p_propvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::SamiStyle) else {
        return E_INVALIDARG;
    };
    // Retail `CSAMIMediaSource::GetStyles` (0x18011a707) clears first, then
    // appends each style as `VT_VECTOR | VT_LPWSTR` (or leaves `VT_EMPTY` if 0).
    let hr = PropVariantClear(p_propvar);
    if hr < 0 {
        return hr;
    }
    if state.parsed.styles.is_empty() {
        return S_OK;
    }
    let wide_names: Vec<Vec<u16>> = state
        .parsed
        .styles
        .iter()
        .map(|s| s.friendly_name.encode_utf16().chain([0]).collect())
        .collect();
    let ptrs: Vec<*const u16> = wide_names.iter().map(|w| w.as_ptr()).collect();
    let mut local_pv = [0u8; PROPVARIANT_SIZE];
    let hr = InitPropVariantFromStringVector(ptrs.as_ptr(), ptrs.len() as u32, local_pv.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    if !writable_guest_bytes(p_propvar, PROPVARIANT_SIZE) {
        let _ = PropVariantClear(local_pv.as_mut_ptr());
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(local_pv.as_ptr(), p_propvar, PROPVARIANT_SIZE);
    S_OK
}

unsafe extern "win64" fn sami_style_set_selected(
    this: *mut c_void,
    pwsz_style: *const u16,
) -> HRESULT {
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::SamiStyle) else {
        return E_INVALIDARG;
    };
    let name = match read_guest_wide(pwsz_style, MAX_STYLE_NAME_CHARS) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut rt = state.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if name.is_empty() {
        // Retail 0x18011f1c0: empty string clears selection to `-1`.
        rt.selected_style = None;
        return S_OK;
    }
    if let Some(idx) = state
        .parsed
        .styles
        .iter()
        .position(|s| s.friendly_name == name)
    {
        rt.selected_style = Some(idx);
    }
    S_OK
}

unsafe extern "win64" fn sami_style_get_selected(
    this: *mut c_void,
    ppwsz_style: *mut *mut u16,
) -> HRESULT {
    if ppwsz_style.is_null() || !writable_guest(ppwsz_style) {
        return E_POINTER;
    }
    let Some((_, state)) = LIVE_SAMI_SOURCES.pin(this, SourceInterfaceKind::SamiStyle) else {
        return E_INVALIDARG;
    };
    let selected_idx = state
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .selected_style;
    let text = selected_idx
        .and_then(|idx| state.parsed.styles.get(idx))
        .map_or("", |s| s.friendly_name.as_str());
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let bytes = units.len() * std::mem::size_of::<u16>();
    let mem = CoTaskMemAlloc(bytes).cast::<u16>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), mem, units.len());
    if write_checked(ppwsz_style, mem).is_err() {
        CoTaskMemFree(mem.cast());
        return E_POINTER;
    }
    S_OK
}

fn sami_style_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            sami_style_qi as *const () as usize,
            sami_style_add_ref as *const () as usize,
            sami_style_release as *const () as usize,
            sami_style_get_count as *const () as usize,
            sami_style_get_styles as *const () as usize,
            sami_style_set_selected as *const () as usize,
            sami_style_get_selected as *const () as usize,
        ]
    })
}

// --- CSAMIMediaStream (IMFMediaStream, 10 slots) ---

unsafe extern "win64" fn sami_stream_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_SAMI_STREAMS.query_interface(
        this,
        riid,
        ppv,
        &[IID_IMFMediaEventGenerator, IID_IMFMediaStream],
    )
}

unsafe extern "win64" fn sami_stream_add_ref(this: *mut c_void) -> u32 {
    LIVE_SAMI_STREAMS.add_ref(this)
}

unsafe extern "win64" fn sami_stream_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SAMI_STREAMS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn sami_stream_get_event(
    this: *mut c_void,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() || write_checked(pp_event, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let mut ev_local: *mut c_void = null_mut();
    let hr = com_call_slot(
        handle.source.streams[handle.stream_index].events.as_ptr(),
        3,
        dw_flags as u64,
        (&mut ev_local as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_event, ev_local).is_err() {
        safe_release_guest_com(ev_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_stream_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let cb = match GuestComRef::retain_callback(p_callback) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let st = if punk_state.is_null() {
        None
    } else {
        match GuestComRef::retain_unknown(punk_state) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    let st_ptr = st.as_ref().map_or(null_mut(), GuestComRef::as_ptr);
    com_call_slot(
        handle.source.streams[handle.stream_index].events.as_ptr(),
        4,
        cb.as_ptr() as u64,
        st_ptr as u64,
        0,
    )
}

unsafe extern "win64" fn sami_stream_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() || write_checked(pp_event, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(pinned_res) = pin_native_async_result(p_result) else {
        return E_INVALIDARG;
    };
    let mut ev_local: *mut c_void = null_mut();
    let hr = com_call_slot(
        handle.source.streams[handle.stream_index].events.as_ptr(),
        5,
        pinned_res.as_ptr() as u64,
        (&mut ev_local as *mut *mut c_void) as u64,
        0,
    );
    drop(pinned_res);
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_event, ev_local).is_err() {
        safe_release_guest_com(ev_local);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_stream_queue_event(
    this: *mut c_void,
    met: u32,
    guid_extended: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let ext = match read_guest_guid(guid_extended) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !pv_value.is_null() && !readable_bytes(pv_value, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    queue_event_var(
        &handle.source.streams[handle.stream_index].events,
        met,
        &ext,
        hr_status,
        pv_value,
    )
}

unsafe extern "win64" fn sami_stream_get_media_source(
    this: *mut c_void,
    pp_media_source: *mut *mut c_void,
) -> HRESULT {
    if pp_media_source.is_null() || write_checked(pp_media_source, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if handle
        .source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    if !LIVE_SAMI_SOURCES.add_ref_primary(handle.source_primary) {
        return MF_E_SHUTDOWN;
    }
    if write_checked(pp_media_source, handle.source_primary as *mut c_void).is_err() {
        let dropped = LIVE_SAMI_SOURCES.release_primary(handle.source_primary);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_stream_get_descriptor(
    this: *mut c_void,
    pp_sd: *mut *mut c_void,
) -> HRESULT {
    if pp_sd.is_null() || write_checked(pp_sd, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if handle
        .source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    let sd_ptr = handle.source.streams[handle.stream_index]
        .descriptor
        .clone()
        .into_raw();
    if write_checked(pp_sd, sd_ptr).is_err() {
        safe_release_guest_com(sd_ptr);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn sami_stream_request_sample(
    this: *mut c_void,
    p_token: *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_SAMI_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_optional_unknown(p_token) {
        return hr;
    }
    let token_ref = if p_token.is_null() {
        None
    } else {
        match GuestComRef::retain_unknown(p_token) {
            Ok(t) => Some(t),
            Err(hr) => return hr,
        }
    };

    let idx = handle.stream_index;
    let stream_def = &handle.source.parsed.streams[idx];
    let (cue_idx, selected_style, discontinuity) = {
        let mut rt = handle
            .source
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if rt.phase != SourcePhase::Started || !rt.streams[idx].selected {
            return MF_E_MEDIA_SOURCE_WRONGSTATE;
        }
        if rt.streams[idx].eos {
            return MF_E_END_OF_STREAM;
        }
        if rt.streams[idx].cue_index >= stream_def.cues.len() {
            rt.streams[idx].eos = true;
            let all_eos = rt.streams.iter().all(|s| !s.selected || s.eos);
            drop(rt);
            drop(token_ref);
            let hr = queue_event_var(
                &handle.source.streams[idx].events,
                ME_END_OF_STREAM,
                &Guid::ZERO,
                S_OK,
                null(),
            );
            if hr < 0 || !all_eos {
                return hr;
            }
            return queue_event_var(
                &handle.source.events,
                ME_END_OF_PRESENTATION,
                &Guid::ZERO,
                S_OK,
                null(),
            );
        }
        let cue_idx = rt.streams[idx].cue_index;
        let disc = rt.streams[idx].discontinuity;
        let style = rt.selected_style;
        rt.streams[idx].cue_index += 1;
        rt.streams[idx].discontinuity = false;
        (cue_idx, style, disc)
    };

    let payload = format_sami_sample(&handle.source.parsed, idx, cue_idx, selected_style);
    let start_ms = stream_def.cues[cue_idx].start_ms;
    let next_start_ms = stream_def
        .cues
        .get(cue_idx + 1)
        .map(|c| c.start_ms)
        .filter(|&next| next > start_ms);
    let sample_time = start_ms.saturating_mul(HNS_PER_MS).min(i64::MAX as u64) as i64;
    let sample_duration = next_start_ms.map_or(0i64, |next| {
        (next - start_ms)
            .saturating_mul(HNS_PER_MS)
            .min(i64::MAX as u64) as i64
    });

    let sample = match (|| -> Result<ComPtr, HRESULT> {
        let len = u32::try_from(payload.len()).map_err(|_| E_OUTOFMEMORY)?;
        let buf = receive_com(|out| MFCreateMemoryBuffer(len, out))?;
        let mut dst: *mut u8 = null_mut();
        check_hr(com_call_slot(
            buf.as_ptr(),
            3,
            (&mut dst as *mut *mut u8) as u64,
            0,
            0,
        ))?;
        if dst.is_null() {
            let _ = com_call_slot(buf.as_ptr(), 4, 0, 0, 0);
            return Err(E_UNEXPECTED);
        }
        std::ptr::copy_nonoverlapping(payload.as_ptr(), dst, payload.len());
        check_hr(com_call_slot(buf.as_ptr(), 4, 0, 0, 0))?;
        check_hr(com_call_slot(buf.as_ptr(), 6, len as u64, 0, 0))?;

        let sample = receive_com(|out| MFCreateSample(out))?;
        check_hr(com_call_slot(
            sample.as_ptr(),
            42,
            buf.as_usize() as u64,
            0,
            0,
        ))?;
        check_hr(com_call_slot(sample.as_ptr(), 36, sample_time as u64, 0, 0))?;
        if sample_duration > 0 {
            check_hr(com_call_slot(
                sample.as_ptr(),
                38,
                sample_duration as u64,
                0,
                0,
            ))?;
        }
        check_hr(com_call_slot(
            sample.as_ptr(),
            21,
            &MFSampleExtension_CleanPoint as *const Guid as u64,
            1,
            0,
        ))?;
        if discontinuity {
            check_hr(com_call_slot(
                sample.as_ptr(),
                21,
                &MF_SAMPLE_EXTENSION_DISCONTINUITY as *const Guid as u64,
                1,
                0,
            ))?;
        }
        if let Some(ref tok) = token_ref {
            check_hr(com_call_slot(
                sample.as_ptr(),
                27,
                &MF_SAMPLE_EXTENSION_TOKEN as *const Guid as u64,
                tok.as_ptr() as u64,
                0,
            ))?;
        }
        Ok(sample)
    })() {
        Ok(s) => s,
        Err(hr) => {
            // Roll back cursor if sample allocation failed.
            let mut rt = handle
                .source
                .runtime
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if rt.streams[idx].cue_index > cue_idx {
                rt.streams[idx].cue_index = cue_idx;
            }
            return hr;
        }
    };
    drop(token_ref);

    if handle
        .source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    queue_event_unk(
        &handle.source.streams[idx].events,
        ME_MEDIA_SAMPLE,
        &Guid::ZERO,
        S_OK,
        sample.as_ptr(),
    )
}

fn sami_stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            sami_stream_qi as *const () as usize,
            sami_stream_add_ref as *const () as usize,
            sami_stream_release as *const () as usize,
            sami_stream_get_event as *const () as usize,
            sami_stream_begin_get_event as *const () as usize,
            sami_stream_end_get_event as *const () as usize,
            sami_stream_queue_event as *const () as usize,
            sami_stream_get_media_source as *const () as usize,
            sami_stream_get_descriptor as *const () as usize,
            sami_stream_request_sample as *const () as usize,
        ]
    })
}

// ============================================================================
// CSAMIByteStreamPlugin (IMFByteStreamHandler, 7 slots) & Async Worker
// ============================================================================

struct SamiPluginState {
    owner_id: u64,
}

struct SamiCancelCookieState {
    owner_id: u64,
    cancelled: AtomicBool,
}

struct SamiOpenOutcome {
    owner_id: u64,
    consumed: AtomicBool,
    result: Mutex<Option<Result<ComPtr, HRESULT>>>,
}

struct SamiOpenJob {
    stream: GuestComRef,
    cookie: Arc<SamiCancelCookieState>,
    async_result: ComPtr,
    outcome: Arc<SamiOpenOutcome>,
    _permit: PendingAsyncPermit,
}

unsafe fn invoke_bs_get_caps(bs: *mut c_void) -> Result<u32, HRESULT> {
    let f = validated_com_method(bs, 3)?;
    let mut caps = 0u32;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        (&mut caps as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    Ok(caps)
}

unsafe fn invoke_bs_get_length(bs: *mut c_void) -> Result<u64, HRESULT> {
    let f = validated_com_method(bs, 4)?;
    let mut len = 0u64;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        (&mut len as *mut u64) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    Ok(len)
}

unsafe fn invoke_bs_get_pos(bs: *mut c_void) -> Result<u64, HRESULT> {
    let f = validated_com_method(bs, 6)?;
    let mut pos = 0u64;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        (&mut pos as *mut u64) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    Ok(pos)
}

unsafe fn invoke_bs_set_pos(bs: *mut c_void, pos: u64) -> Result<(), HRESULT> {
    let f = validated_com_method(bs, 7)?;
    check_hr(crate::call_guest8(f, bs as u64, pos, 0, 0, 0, 0, 0, 0) as HRESULT)
}

unsafe fn invoke_bs_read(bs: *mut c_void, dst: &mut [u8]) -> Result<usize, HRESULT> {
    let f = validated_com_method(bs, 9)?;
    let mut read_count = 0u32;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        dst.as_mut_ptr() as u64,
        dst.len() as u64,
        (&mut read_count as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    if (read_count as usize) > dst.len() {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    Ok(read_count as usize)
}

unsafe fn read_and_open_sami(
    stream: &GuestComRef,
    cookie: &SamiCancelCookieState,
) -> Result<ComPtr, HRESULT> {
    if cookie.cancelled.load(Ordering::Acquire) {
        return Err(MF_E_OPERATION_CANCELLED);
    }
    let bs = stream.as_ptr();
    let caps = invoke_bs_get_caps(bs)?;
    if (caps & MFBYTESTREAM_IS_READABLE) == 0 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    if (caps & MFBYTESTREAM_IS_SEEKABLE) == 0 {
        return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
    }

    let saved_pos = invoke_bs_get_pos(bs)?;
    let read_result = (|| -> Result<Vec<u8>, HRESULT> {
        invoke_bs_set_pos(bs, 0)?;
        let total_len = invoke_bs_get_length(bs)?;
        if total_len < SAMI_SIGNATURE.len() as u64 {
            return Err(MF_E_CANNOT_PARSE_BYTESTREAM);
        }
        if total_len > MAX_SAMI_FILE_BYTES as u64 {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }

        // Retail `OnReadSignature`: read 6-byte signature first.
        let mut sig = [0u8; 6];
        let mut sig_filled = 0usize;
        while sig_filled < sig.len() {
            if cookie.cancelled.load(Ordering::Acquire) {
                return Err(MF_E_OPERATION_CANCELLED);
            }
            let n = invoke_bs_read(bs, &mut sig[sig_filled..])?;
            if n == 0 {
                return Err(MF_E_CANNOT_PARSE_BYTESTREAM);
            }
            sig_filled += n;
        }
        if &sig != SAMI_SIGNATURE {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }

        let target_len = total_len as usize;
        let mut raw = Vec::new();
        raw.try_reserve_exact(target_len)
            .map_err(|_| E_OUTOFMEMORY)?;
        raw.extend_from_slice(&sig);

        let mut chunk = vec![0u8; MAX_SAMI_READ_CHUNK];
        while raw.len() < target_len {
            if cookie.cancelled.load(Ordering::Acquire) {
                return Err(MF_E_OPERATION_CANCELLED);
            }
            let want = (target_len - raw.len()).min(chunk.len());
            let n = invoke_bs_read(bs, &mut chunk[..want])?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        Ok(raw)
    })();

    // Always restore original stream cursor before returning.
    let _ = invoke_bs_set_pos(bs, saved_pos);
    let raw = read_result?;
    if cookie.cancelled.load(Ordering::Acquire) {
        return Err(MF_E_OPERATION_CANCELLED);
    }
    let parsed = parse_sami(&raw)?;
    if cookie.cancelled.load(Ordering::Acquire) {
        return Err(MF_E_OPERATION_CANCELLED);
    }
    build_sami_media_source(parsed)
}

// --- Cancel cookie IUnknown (3 slots) ---

unsafe extern "win64" fn cancel_cookie_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_CANCEL_COOKIES.query_interface(this, riid, ppv, &[])
}

unsafe extern "win64" fn cancel_cookie_add_ref(this: *mut c_void) -> u32 {
    LIVE_CANCEL_COOKIES.add_ref(this)
}

unsafe extern "win64" fn cancel_cookie_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_CANCEL_COOKIES.release(this);
    drop(dropped);
    refs
}

fn cancel_cookie_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            cancel_cookie_qi as *const () as usize,
            cancel_cookie_add_ref as *const () as usize,
            cancel_cookie_release as *const () as usize,
        ]
    })
}

// --- Internal IMFAsyncCallback work-queue job (5 slots) ---

unsafe extern "win64" fn open_worker_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_OPEN_WORKERS.query_interface(this, riid, ppv, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn open_worker_add_ref(this: *mut c_void) -> u32 {
    LIVE_OPEN_WORKERS.add_ref(this)
}

unsafe extern "win64" fn open_worker_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_OPEN_WORKERS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn open_worker_get_params(
    _this: *mut c_void,
    pdw_flags: *mut u32,
    pdw_queue: *mut u32,
) -> HRESULT {
    if !pdw_flags.is_null() {
        let _ = write_checked(pdw_flags, 0);
    }
    if !pdw_queue.is_null() {
        let _ = write_checked(pdw_queue, MFASYNC_CALLBACK_QUEUE_IO);
    }
    S_OK
}

unsafe extern "win64" fn open_worker_invoke(
    this: *mut c_void,
    _p_work_result: *mut c_void,
) -> HRESULT {
    let Some(job) = LIVE_OPEN_WORKERS.pin(this) else {
        return E_INVALIDARG;
    };
    let outcome = read_and_open_sami(&job.stream, &job.cookie);
    let status = match &outcome {
        Ok(_) => S_OK,
        Err(hr) => *hr,
    };
    {
        let mut slot = job.outcome.result.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(outcome);
    }
    let _ = com_call_slot(job.async_result.as_ptr(), 5, status as u32 as u64, 0, 0);
    let _ = MFInvokeCallback(job.async_result.as_ptr());
    S_OK
}

fn open_worker_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            open_worker_qi as *const () as usize,
            open_worker_add_ref as *const () as usize,
            open_worker_release as *const () as usize,
            open_worker_get_params as *const () as usize,
            open_worker_invoke as *const () as usize,
        ]
    })
}

// --- CSAMIByteStreamPlugin IMFByteStreamHandler (7 slots) ---

unsafe extern "win64" fn sami_plugin_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_SAMI_PLUGINS.query_interface(this, riid, ppv, &[IID_IMFByteStreamHandler])
}

unsafe extern "win64" fn sami_plugin_add_ref(this: *mut c_void) -> u32 {
    LIVE_SAMI_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn sami_plugin_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_SAMI_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn sami_plugin_begin_create_object(
    this: *mut c_void,
    p_byte_stream: *mut c_void,
    pwsz_url: *const u16,
    dw_flags: u32,
    p_props: *mut c_void,
    pp_cancel_cookie: *mut *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    if !pp_cancel_cookie.is_null() && write_checked(pp_cancel_cookie, null_mut()).is_err() {
        return E_POINTER;
    }
    let Some(plugin) = LIVE_SAMI_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_byte_stream.is_null() || p_callback.is_null() {
        return E_POINTER;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        == (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM)
        || (dw_flags & (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE))
            == (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE)
    {
        return MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        != MF_RESOLUTION_MEDIASOURCE
    {
        return E_INVALIDARG;
    }
    if !pwsz_url.is_null() {
        let url_str = match read_guest_wide(pwsz_url, MAX_URL_CHARS) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Err(hr) = reject_network_url_hint(&url_str) {
            return hr;
        }
    }
    if let Err(hr) = validate_async_callback(p_callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(punk_state) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(p_props) {
        return hr;
    }

    let permit = match PendingAsyncPermit::acquire() {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let bs_ref = match GuestComRef::query_byte_stream(p_byte_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    // Revalidate callback and optional state after guest `QueryInterface` reentry.
    let cb_ref = match GuestComRef::retain_callback(p_callback) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let state_ref = if punk_state.is_null() {
        None
    } else {
        let retained = match GuestComRef::retain_unknown(punk_state) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Err(hr) = validate_async_callback(cb_ref.as_ptr()) {
            return hr;
        }
        Some(retained)
    };

    let state_ptr = state_ref.as_ref().map_or(null_mut(), GuestComRef::as_ptr);
    let async_result =
        match receive_com(|out| MFCreateAsyncResult(null_mut(), cb_ref.as_ptr(), state_ptr, out)) {
            Ok(r) => r,
            Err(hr) => return hr,
        };
    // `MFCreateAsyncResult` now owns references to callback and state.
    drop(state_ref);
    drop(cb_ref);

    let outcome = Arc::new(SamiOpenOutcome {
        owner_id: plugin.owner_id,
        consumed: AtomicBool::new(false),
        result: Mutex::new(None),
    });
    let Some(ext) = async_extension(async_result.as_ptr()) else {
        return E_UNEXPECTED;
    };
    if ext.set(Box::new(Arc::clone(&outcome))).is_err() {
        return E_UNEXPECTED;
    }

    let cookie_state = Arc::new(SamiCancelCookieState {
        owner_id: plugin.owner_id,
        cancelled: AtomicBool::new(false),
    });
    let cookie_raw = if pp_cancel_cookie.is_null() {
        None
    } else {
        match LIVE_CANCEL_COOKIES.alloc(cancel_cookie_vtable(), Arc::clone(&cookie_state)) {
            Ok(raw) => Some(raw),
            Err(hr) => return hr,
        }
    };

    if let Some(raw) = cookie_raw {
        // Revalidate `pp_cancel_cookie` after all guest `QueryInterface`/`AddRef` reentry
        // before queueing the async worker.
        if write_checked(pp_cancel_cookie, raw).is_err() {
            let _ = LIVE_CANCEL_COOKIES.revoke(raw);
            return E_POINTER;
        }
    }

    let job = Arc::new(SamiOpenJob {
        stream: bs_ref,
        cookie: cookie_state,
        async_result,
        outcome,
        _permit: permit,
    });
    let worker = match LIVE_OPEN_WORKERS.alloc(open_worker_vtable(), job) {
        Ok(w) => w,
        Err(hr) => {
            if let Some(raw) = cookie_raw {
                let _ = write_checked(pp_cancel_cookie, null_mut());
                let _ = LIVE_CANCEL_COOKIES.revoke(raw);
            }
            return hr;
        }
    };

    let hr = MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_IO, worker, null_mut());
    let (_, dropped) = LIVE_OPEN_WORKERS.release(worker);
    drop(dropped);
    if hr < 0 {
        if let Some(raw) = cookie_raw {
            let _ = write_checked(pp_cancel_cookie, null_mut());
            let _ = LIVE_CANCEL_COOKIES.revoke(raw);
        }
        return hr;
    }
    S_OK
}

unsafe extern "win64" fn sami_plugin_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_SAMI_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_object_type.is_null() || pp_object.is_null() {
        return E_POINTER;
    }
    if !writable_guest(p_object_type) || !writable_guest(pp_object) {
        return E_POINTER;
    }
    if spans_overlap(p_object_type as usize, 4, pp_object as usize, 8) {
        return E_INVALIDARG;
    }
    p_object_type.write_unaligned(MF_OBJECT_INVALID);
    pp_object.write_unaligned(null_mut());
    if p_result.is_null() {
        return E_POINTER;
    }

    let Some(pinned_result) = pin_native_async_result(p_result) else {
        return E_UNEXPECTED;
    };
    let Some(outcome) = async_extension(pinned_result.as_ptr())
        .and_then(|cell| cell.get())
        .and_then(|any| any.downcast_ref::<Arc<SamiOpenOutcome>>())
        .cloned()
    else {
        return E_UNEXPECTED;
    };
    if outcome.owner_id != plugin.owner_id {
        return E_UNEXPECTED;
    }
    if outcome.consumed.swap(true, Ordering::AcqRel) {
        return E_UNEXPECTED;
    }
    let taken = outcome
        .result
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(pinned_result);

    match taken {
        Some(Ok(source)) => {
            if !writable_guest(p_object_type) || !writable_guest(pp_object) {
                drop(source);
                return E_POINTER;
            }
            p_object_type.write_unaligned(MF_OBJECT_MEDIASOURCE);
            pp_object.write_unaligned(source.into_raw());
            S_OK
        }
        Some(Err(hr)) => hr,
        None => MF_E_NOTACCEPTING,
    }
}

unsafe extern "win64" fn sami_plugin_cancel_object_creation(
    this: *mut c_void,
    p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_SAMI_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_cancel_cookie.is_null() {
        return E_POINTER;
    }
    let Some(cookie) = LIVE_CANCEL_COOKIES.pin(p_cancel_cookie) else {
        return E_UNEXPECTED;
    };
    if cookie.owner_id != plugin.owner_id {
        return E_UNEXPECTED;
    }
    cookie.cancelled.store(true, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn sami_plugin_get_max_bytes(
    this: *mut c_void,
    pqw_bytes: *mut u64,
) -> HRESULT {
    let Some(_plugin) = LIVE_SAMI_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if pqw_bytes.is_null() || !writable_guest(pqw_bytes) {
        return E_POINTER;
    }
    pqw_bytes.write_unaligned(SAMI_MAX_PROBE_BYTES);
    S_OK
}

fn sami_plugin_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            sami_plugin_qi as *const () as usize,
            sami_plugin_add_ref as *const () as usize,
            sami_plugin_release as *const () as usize,
            sami_plugin_begin_create_object as *const () as usize,
            sami_plugin_end_create_object as *const () as usize,
            sami_plugin_cancel_object_creation as *const () as usize,
            sami_plugin_get_max_bytes as *const () as usize,
        ]
    })
}

/// `HRESULT WINAPI MFCreateSAMIByteStreamPlugin(REFIID riid, void **ppvHandler)`
pub unsafe extern "win64" fn MFCreateSAMIByteStreamPlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() || !writable_guest(ppv_handler) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv_handler` in case they alias.
    let iid = match read_guest_guid(riid) {
        Ok(g) => g,
        Err(hr) => {
            ppv_handler.write_unaligned(null_mut());
            return hr;
        }
    };
    ppv_handler.write_unaligned(null_mut());
    if iid != IID_IUnknown && iid != IID_IMFByteStreamHandler {
        return E_NOINTERFACE;
    }
    let state = Arc::new(SamiPluginState {
        owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
    });
    let raw = match LIVE_SAMI_PLUGINS.alloc(sami_plugin_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_handler, raw).is_err() {
        let _ = LIVE_SAMI_PLUGINS.revoke(raw);
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// Native Unit Tests (must remain at bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, register_vtable};
    use crate::misc::mf::tests::TestPlatform;
    use crate::misc::mfplat::MFCreateMFByteStreamOnStream;
    use crate::misc::ole32::memory_stream;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc;
    use std::time::Duration;

    const SAMPLE_SAMI: &str = concat!(
        "<SAMI>\r\n",
        "<HEAD>\r\n",
        "<TITLE>Local SAMI Test</TITLE>\r\n",
        "<STYLE TYPE=\"text/css\">\r\n",
        "<!--\r\n",
        "P { font-size: 12pt; font-family: Arial; }\r\n",
        ".ENUSCC { Name: English; lang: en-US; SAMIType: CC; }\r\n",
        ".FRFRCC { Name: French; lang: fr-FR; SAMIType: CC; }\r\n",
        "#STD { Name: Standard; color: white; }\r\n",
        "#BIG { Name: LargePrint; font-size: 24pt; }\r\n",
        "#Source { color: yellow; }\r\n",
        "-->\r\n",
        "</STYLE>\r\n",
        "</HEAD>\r\n",
        "<BODY>\r\n",
        "<SYNC Start=1000><P Class=ENUSCC ID=Source>Host</P><P Class=ENUSCC>Hello world</P><P Class=FRFRCC>Bonjour</P></SYNC>\r\n",
        "<SYNC Start=3500><P Class=ENUSCC>Second line</P><P Class=FRFRCC>Deuxieme ligne</P></SYNC>\r\n",
        "<SYNC Start=6000><P Class=ENUSCC>&nbsp;</P></SYNC>\r\n",
        "</BODY>\r\n",
        "</SAMI>\r\n",
    );

    #[repr(C)]
    struct TestAsyncCb {
        vtbl: *const usize,
        refs: AtomicU32,
        tx: Mutex<Option<mpsc::Sender<ComPtr>>>,
    }

    unsafe extern "win64" fn tcb_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IMFAsyncCallback {
            tcb_add_ref(this);
            ppv.write_unaligned(this);
            S_OK
        } else {
            ppv.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn tcb_add_ref(this: *mut c_void) -> u32 {
        (*(this as *const TestAsyncCb))
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }

    unsafe extern "win64" fn tcb_release(this: *mut c_void) -> u32 {
        let prev = (*(this as *const TestAsyncCb))
            .refs
            .fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this as *mut TestAsyncCb));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn tcb_get_params(
        _this: *mut c_void,
        pdw_flags: *mut u32,
        pdw_queue: *mut u32,
    ) -> HRESULT {
        if !pdw_flags.is_null() {
            pdw_flags.write_unaligned(0);
        }
        if !pdw_queue.is_null() {
            pdw_queue.write_unaligned(MFASYNC_CALLBACK_QUEUE_IO);
        }
        S_OK
    }

    unsafe extern "win64" fn tcb_invoke(this: *mut c_void, p_res: *mut c_void) -> HRESULT {
        if let Some(res) = ComPtr::retain(p_res) {
            if let Some(tx) = (*(this as *const TestAsyncCb))
                .tx
                .lock()
                .unwrap()
                .take()
            {
                let _ = tx.send(res);
            }
        }
        S_OK
    }

    unsafe fn make_test_cb() -> (ComPtr, mpsc::Receiver<ComPtr>) {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vt = VTBL.get_or_init(|| {
            register_vtable([
                tcb_qi as *const () as usize,
                tcb_add_ref as *const () as usize,
                tcb_release as *const () as usize,
                tcb_get_params as *const () as usize,
                tcb_invoke as *const () as usize,
            ])
        });
        let (tx, rx) = mpsc::channel();
        let raw = Box::into_raw(Box::new(TestAsyncCb {
            vtbl: vt.as_ptr(),
            refs: AtomicU32::new(1),
            tx: Mutex::new(Some(tx)),
        }));
        (ComPtr::from_raw(raw.cast()).unwrap(), rx)
    }

    unsafe fn make_mem_bs(bytes: &[u8]) -> ComPtr {
        let st = ComPtr::from_raw(memory_stream(bytes)).unwrap();
        receive_com(|out| MFCreateMFByteStreamOnStream(st.as_ptr(), out)).unwrap()
    }

    unsafe fn resolve_sami(plugin: &ComPtr, bytes: &[u8]) -> Result<ComPtr, HRESULT> {
        let bs = make_mem_bs(bytes);
        let (cb, rx) = make_test_cb();
        let mut cookie: *mut c_void = null_mut();
        let hr = com_call_slot_raw(
            plugin.as_ptr(),
            3,
            &[
                bs.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                (&mut cookie as *mut *mut c_void) as u64,
                cb.as_usize() as u64,
                0,
            ],
        )
        .unwrap() as HRESULT;
        assert_eq!(hr, S_OK);
        let _cookie = ComPtr::from_raw(cookie).unwrap();
        let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut kind = 99u32;
        let mut obj: *mut c_void = null_mut();
        let end_hr = com_call_slot(
            plugin.as_ptr(),
            4,
            res.as_usize() as u64,
            (&mut kind as *mut u32) as u64,
            (&mut obj as *mut *mut c_void) as u64,
        );
        if end_hr < 0 {
            assert_eq!(kind, MF_OBJECT_INVALID);
            assert!(obj.is_null());
            Err(end_hr)
        } else {
            assert_eq!(kind, MF_OBJECT_MEDIASOURCE);
            Ok(ComPtr::from_raw(obj).unwrap())
        }
    }

    #[test]
    fn sami_plugin_factory_validation_unaligned_and_max_bytes() {
        unsafe {
            assert_eq!(
                MFCreateSAMIByteStreamPlugin(&IID_IMFByteStreamHandler, null_mut()),
                E_POINTER
            );
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(MFCreateSAMIByteStreamPlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());

            assert_eq!(
                MFCreateSAMIByteStreamPlugin(&IID_IMFMediaSource, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Unaligned IID and unaligned output pointer.
            let mut iid_buf = [0xAAu8; 17];
            let unaligned_iid = iid_buf.as_mut_ptr().add(1).cast::<Guid>();
            unaligned_iid.write_unaligned(IID_IMFByteStreamHandler);
            let mut out_buf = [0x55u8; 10];
            let unaligned_out = out_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateSAMIByteStreamPlugin(unaligned_iid, unaligned_out),
                S_OK
            );
            assert_eq!((out_buf[0], out_buf[9]), (0x55, 0x55));
            let plugin = ComPtr::from_raw(unaligned_out.read_unaligned()).unwrap();

            // GetMaxNumberOfBytesRequiredForResolution -> 6 (unaligned).
            let mut sz_buf = [0xEEu8; 10];
            let unaligned_sz = sz_buf.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                com_call_slot(plugin.as_ptr(), 6, unaligned_sz as u64, 0, 0),
                S_OK
            );
            assert_eq!(unaligned_sz.read_unaligned(), 6);
            assert_eq!((sz_buf[0], sz_buf[9]), (0xEE, 0xEE));
            assert_eq!(com_call_slot(plugin.as_ptr(), 6, 0, 0, 0), E_POINTER);
        }
    }

    #[test]
    fn sami_plugin_parses_local_stream_styles_descriptors_and_delivers_samples() {
        let _platform = TestPlatform::start();
        unsafe {
            let plugin =
                receive_com(|out| MFCreateSAMIByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();

            // Signature rejection tests (matches retail OnReadSignature).
            assert_eq!(
                resolve_sami(&plugin, b"<SAM").err(),
                Some(MF_E_CANNOT_PARSE_BYTESTREAM)
            );
            assert_eq!(
                resolve_sami(&plugin, b"RIFF0000WAVE").err(),
                Some(MF_E_INVALID_FILE_FORMAT)
            );

            // Reject network URL hint in BeginCreateObject without network I/O.
            let bs = make_mem_bs(SAMPLE_SAMI.as_bytes());
            let (cb, _rx) = make_test_cb();
            let http_url: Vec<u16> = "http://example.invalid/captions.smi"
                .encode_utf16()
                .chain([0])
                .collect();
            let net_hr = com_call_slot_raw(
                plugin.as_ptr(),
                3,
                &[
                    bs.as_usize() as u64,
                    http_url.as_ptr() as u64,
                    MF_RESOLUTION_MEDIASOURCE as u64,
                    0,
                    0,
                    cb.as_usize() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(net_hr, MF_E_UNSUPPORTED_SCHEME);

            // Resolve valid local SAMI byte stream.
            let source = resolve_sami(&plugin, SAMPLE_SAMI.as_bytes()).unwrap();

            // Check COM identity across IMFMediaSource, IMFGetService, IMFSAMIStyle.
            let get_svc =
                receive_com(|out| com_call_qi(source.as_ptr(), &IID_IMFGetService, out)).unwrap();
            let style_via_svc = receive_com(|out| {
                com_call_slot(
                    get_svc.as_ptr(),
                    3,
                    &MF_SAMI_SERVICE as *const Guid as u64,
                    &IID_IMF_SAMI_STYLE as *const Guid as u64,
                    out as u64,
                )
            })
            .unwrap();
            let unk_from_style =
                receive_com(|out| com_call_qi(style_via_svc.as_ptr(), &IID_IUnknown, out)).unwrap();
            assert_eq!(unk_from_style.as_ptr(), source.as_ptr());

            // Check IMFSAMIStyle: count == 2 ("Standard", "LargePrint"), initial == "Standard".
            let mut style_count = 0u32;
            assert_eq!(
                com_call_slot(
                    style_via_svc.as_ptr(),
                    3,
                    (&mut style_count as *mut u32) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(style_count, 2);

            let mut styles_pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(
                    style_via_svc.as_ptr(),
                    4,
                    styles_pv.as_mut_ptr() as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([styles_pv[0], styles_pv[1]]), 0x101F); // VT_VECTOR | VT_LPWSTR
            assert_eq!(
                u32::from_le_bytes(styles_pv[8..12].try_into().unwrap()),
                2
            );
            assert_eq!(PropVariantClear(styles_pv.as_mut_ptr()), S_OK);

            let mut cur_style: *mut u16 = null_mut();
            assert_eq!(
                com_call_slot(
                    style_via_svc.as_ptr(),
                    6,
                    (&mut cur_style as *mut *mut u16) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(read_guest_wide(cur_style, 64).unwrap(), "Standard");
            CoTaskMemFree(cur_style.cast());

            // Switch selected style to "LargePrint".
            let big: Vec<u16> = "LargePrint".encode_utf16().chain([0]).collect();
            assert_eq!(
                com_call_slot(style_via_svc.as_ptr(), 5, big.as_ptr() as u64, 0, 0),
                S_OK
            );
            cur_style = null_mut();
            assert_eq!(
                com_call_slot(
                    style_via_svc.as_ptr(),
                    6,
                    (&mut cur_style as *mut *mut u16) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(read_guest_wide(cur_style, 64).unwrap(), "LargePrint");
            CoTaskMemFree(cur_style.cast());

            // Check Presentation Descriptor: 2 streams, MF_PD_DURATION == 60_000_000 (6s),
            // MF_PD_SAMI_STYLELIST blob present, stream 0 selected by default.
            let pd = receive_com(|out| com_call_slot(source.as_ptr(), 8, out as u64, 0, 0)).unwrap();
            let mut stream_count = 0u32;
            assert_eq!(
                com_call_slot(pd.as_ptr(), 33, (&mut stream_count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(stream_count, 2);

            let mut dur = 0u64;
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    8,
                    &MF_PD_DURATION as *const Guid as u64,
                    (&mut dur as *mut u64) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(dur, 60_000_000);

            // Check MF_PD_SAMI_STYLELIST blob size and count == 2.
            let mut blob_sz = 0u32;
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    14,
                    &MF_PD_SAMI_STYLELIST as *const Guid as u64,
                    (&mut blob_sz as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert!(blob_sz >= 4);
            let mut blob = vec![0u8; blob_sz as usize];
            let mut blob_read = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    pd.as_ptr(),
                    15,
                    &[
                        &MF_PD_SAMI_STYLELIST as *const Guid as u64,
                        blob.as_mut_ptr() as u64,
                        blob_sz as u64,
                        (&mut blob_read as *mut u32) as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(blob_read, blob_sz);
            assert_eq!(u32::from_le_bytes(blob[0..4].try_into().unwrap()), 2);

            // Start source at 0 and pull first caption sample from stream 0.
            let pos_empty = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(
                    source.as_ptr(),
                    9,
                    pd.as_usize() as u64,
                    &Guid::ZERO as *const Guid as u64,
                    pos_empty.as_ptr() as u64,
                ),
                S_OK
            );
            let ev_new = receive_com(|out| com_call_slot(source.as_ptr(), 3, 1, out as u64, 0))
                .unwrap();
            let mut met = 0u32;
            assert_eq!(
                com_call_slot(ev_new.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(met, ME_NEW_STREAM);
            let mut pv_stream = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(ev_new.as_ptr(), 36, pv_stream.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            let stream0_ptr =
                usize::from_le_bytes(pv_stream[8..16].try_into().unwrap()) as *mut c_void;
            assert!(!stream0_ptr.is_null());
            com_call_add_ref(stream0_ptr);
            let stream0 = ComPtr::from_raw(stream0_ptr).unwrap();
            let _ = PropVariantClear(pv_stream.as_mut_ptr());

            // Drain ME_SOURCE_STARTED on source and ME_STREAM_STARTED on stream0.
            let ev_src_started =
                receive_com(|out| com_call_slot(source.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut src_met = 0u32;
            assert_eq!(
                com_call_slot(
                    ev_src_started.as_ptr(),
                    33,
                    (&mut src_met as *mut u32) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(src_met, ME_SOURCE_STARTED);

            let ev_ss = receive_com(|out| com_call_slot(stream0.as_ptr(), 3, 1, out as u64, 0))
                .unwrap();
            let mut ss_met = 0u32;
            assert_eq!(
                com_call_slot(ev_ss.as_ptr(), 33, (&mut ss_met as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(ss_met, ME_STREAM_STARTED);
            assert_eq!(com_call_slot(stream0.as_ptr(), 9, 0, 0, 0), S_OK);
            let ev_sample =
                receive_com(|out| com_call_slot(stream0.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut pv_sample = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(ev_sample.as_ptr(), 36, pv_sample.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            let sample_ptr =
                usize::from_le_bytes(pv_sample[8..16].try_into().unwrap()) as *mut c_void;
            com_call_add_ref(sample_ptr);
            let sample = ComPtr::from_raw(sample_ptr).unwrap();
            let _ = PropVariantClear(pv_sample.as_mut_ptr());

            let mut stime = 0i64;
            let mut sdur = 0i64;
            assert_eq!(
                com_call_slot(sample.as_ptr(), 35, (&mut stime as *mut i64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(sample.as_ptr(), 37, (&mut sdur as *mut i64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(stime, 10_000_000); // 1000 ms
            assert_eq!(sdur, 25_000_000); // 3500 - 1000 = 2500 ms

            let buf =
                receive_com(|out| com_call_slot(sample.as_ptr(), 40, 0, out as u64, 0)).unwrap();
            let mut ptr: *mut u8 = null_mut();
            let mut cur_len = 0u32;
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    (&mut ptr as *mut *mut u8) as u64,
                    0,
                    (&mut cur_len as *mut u32) as u64,
                ),
                S_OK
            );
            let payload = std::slice::from_raw_parts(ptr, cur_len as usize);
            assert_eq!(payload.last(), Some(&0));
            let text = std::str::from_utf8(&payload[..payload.len() - 1]).unwrap();
            assert!(text.contains("Host"));
            assert!(text.contains("Hello world"));
            assert!(text.contains("font-size: 24pt;"));
            assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);

            // Stream::GetMediaSource returns canonical primary IMFMediaSource.
            let parent_src =
                receive_com(|out| com_call_slot(stream0.as_ptr(), 7, out as u64, 0, 0)).unwrap();
            assert_eq!(parent_src.as_ptr(), source.as_ptr());

            // Clear style selection to empty string and verify GetSelectedStyle -> "".
            let empty_w: [u16; 1] = [0];
            assert_eq!(
                com_call_slot(style_via_svc.as_ptr(), 5, empty_w.as_ptr() as u64, 0, 0),
                S_OK
            );
            cur_style = null_mut();
            assert_eq!(
                com_call_slot(
                    style_via_svc.as_ptr(),
                    6,
                    (&mut cur_style as *mut *mut u16) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(read_guest_wide(cur_style, 64).unwrap(), "");
            CoTaskMemFree(cur_style.cast());

            // Seek to 3500 ms -> delivers "Second line" without LargePrint CSS.
            let seek_pv = time_variant_i8(35_000_000);
            assert_eq!(
                com_call_slot(
                    source.as_ptr(),
                    9,
                    pd.as_usize() as u64,
                    &Guid::ZERO as *const Guid as u64,
                    seek_pv.as_ptr() as u64,
                ),
                S_OK
            );
            // Verify ME_UPDATED_STREAM + ME_SOURCE_SEEKED on source, ME_STREAM_SEEKED on stream.
            let ev_upd =
                receive_com(|out| com_call_slot(source.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut m_upd = 0u32;
            assert_eq!(
                com_call_slot(ev_upd.as_ptr(), 33, (&mut m_upd as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(m_upd, ME_UPDATED_STREAM);
            let ev_sk =
                receive_com(|out| com_call_slot(source.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut m_sk = 0u32;
            assert_eq!(
                com_call_slot(ev_sk.as_ptr(), 33, (&mut m_sk as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(m_sk, ME_SOURCE_SEEKED);
            let ev_ssk =
                receive_com(|out| com_call_slot(stream0.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut m_ssk = 0u32;
            assert_eq!(
                com_call_slot(ev_ssk.as_ptr(), 33, (&mut m_ssk as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(m_ssk, ME_STREAM_SEEKED);

            assert_eq!(com_call_slot(stream0.as_ptr(), 9, 0, 0, 0), S_OK);
            let ev_s2 =
                receive_com(|out| com_call_slot(stream0.as_ptr(), 3, 1, out as u64, 0)).unwrap();
            let mut pv_s2 = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(ev_s2.as_ptr(), 36, pv_s2.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            let s2_ptr =
                usize::from_le_bytes(pv_s2[8..16].try_into().unwrap()) as *mut c_void;
            com_call_add_ref(s2_ptr);
            let s2 = ComPtr::from_raw(s2_ptr).unwrap();
            let _ = PropVariantClear(pv_s2.as_mut_ptr());
            let mut s2_time = 0i64;
            assert_eq!(
                com_call_slot(s2.as_ptr(), 35, (&mut s2_time as *mut i64) as u64, 0, 0),
                S_OK
            );
            assert_eq!(s2_time, 35_000_000);
            let buf2 = receive_com(|out| com_call_slot(s2.as_ptr(), 40, 0, out as u64, 0)).unwrap();
            let mut p2: *mut u8 = null_mut();
            let mut len2 = 0u32;
            assert_eq!(
                com_call_slot(
                    buf2.as_ptr(),
                    3,
                    (&mut p2 as *mut *mut u8) as u64,
                    0,
                    (&mut len2 as *mut u32) as u64,
                ),
                S_OK
            );
            let text2 =
                std::str::from_utf8(std::slice::from_raw_parts(p2, len2 as usize - 1)).unwrap();
            assert!(text2.contains("Second line"));
            assert!(!text2.contains("font-size: 24pt;"));
            assert_eq!(com_call_slot(buf2.as_ptr(), 4, 0, 0, 0), S_OK);

            // Pause, Stop, and Shutdown transitions.
            assert_eq!(com_call_slot(source.as_ptr(), 11, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(source.as_ptr(), 10, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(source.as_ptr(), 11, 0, 0, 0),
                MF_E_INVALID_STATE_TRANSITION
            );
            assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(source.as_ptr(), 12, 0, 0, 0), MF_E_SHUTDOWN);
            drop(source);
        }
    }

    #[test]
    fn sami_plugin_rejects_cross_instance_end_and_cancel() {
        let _platform = TestPlatform::start();
        unsafe {
            let p1 =
                receive_com(|out| MFCreateSAMIByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();
            let p2 =
                receive_com(|out| MFCreateSAMIByteStreamPlugin(&IID_IMFByteStreamHandler, out))
                    .unwrap();
            let bs = make_mem_bs(SAMPLE_SAMI.as_bytes());
            let (cb, rx) = make_test_cb();
            let mut cookie_raw: *mut c_void = null_mut();
            let hr = com_call_slot_raw(
                p1.as_ptr(),
                3,
                &[
                    bs.as_usize() as u64,
                    0,
                    MF_RESOLUTION_MEDIASOURCE as u64,
                    0,
                    (&mut cookie_raw as *mut *mut c_void) as u64,
                    cb.as_usize() as u64,
                    0,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let cookie = ComPtr::from_raw(cookie_raw).unwrap();
            let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();

            // Cross-instance CancelObjectCreation and EndCreateObject fail with E_UNEXPECTED.
            assert_eq!(
                com_call_slot(p2.as_ptr(), 5, cookie.as_usize() as u64, 0, 0),
                E_UNEXPECTED
            );
            let mut kind = 99u32;
            let mut obj: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot(
                    p2.as_ptr(),
                    4,
                    res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                E_UNEXPECTED
            );
            assert_eq!(kind, MF_OBJECT_INVALID);
            assert!(obj.is_null());

            // Valid EndCreateObject succeeds once; second call fails with E_UNEXPECTED.
            assert_eq!(
                com_call_slot(
                    p1.as_ptr(),
                    4,
                    res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(kind, MF_OBJECT_MEDIASOURCE);
            let src = ComPtr::from_raw(obj).unwrap();
            assert_eq!(
                com_call_slot(
                    p1.as_ptr(),
                    4,
                    res.as_usize() as u64,
                    (&mut kind as *mut u32) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                E_UNEXPECTED
            );
            assert_eq!(com_call_slot(src.as_ptr(), 12, 0, 0, 0), S_OK);
        }
    }
}
