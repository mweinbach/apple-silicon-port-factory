//! Retail-verified local LPCM Media Foundation byte-stream plugin factory for
//! `mf.dll`:
//! - `MFCreateLPCMByteStreamPlugin` (`CLPCMByteStreamPlugin` implementing
//!   `IMFByteStreamHandler` -> `CLPCMBytewiseMediaSource` implementing
//!   `IMFMediaSource`, `IMFMediaEventGenerator`, `IMFGetService`,
//!   `IMFRateSupport`, and `IMFRateControl`, plus `IMFMediaStream` big-endian
//!   `audio/L16` to little-endian `MFAudioFormat_PCM` sample delivery).
//!
//! # Static factual ABI evidence
//! 1. `MFCreateLPCMByteStreamPlugin`:
//!    - Windows 11 26100.1 x64 `mf.dll` (#40, RVA 0x217e0) passes the
//!      caller's RCX/RDX as REFIID and output for the same class below.
//!      `mfnetcore.dll` (SHA-256
//!      `872e0604fbe7639b013831e72799e00c43516b1f132b6f8defa0339b2c197052`)
//!      has the seven-slot handler at RVA 0xcf460, Begin/End at 0xb81f0
//!      and 0xb8360, and MIME parsing at 0xbcb48. The source's optional
//!      IPropertyStore is not implemented here.
//!    - Retail `mf.dll` `10.0.22621.755` (MSDL `3BAD137C7e000`, SHA-256
//!      `0dedf7a67ed2bfc98f0b757737f5714aea7b9811c4be1d9927750606a43a92c5`),
//!      ord `#39`, RVA `0x42d00` (`retl $0x8` -> 2 args:
//!      `HRESULT WINAPI MFCreateLPCMByteStreamPlugin(REFIID riid, LPVOID *ppvHandler)`):
//!      calls `api-ms-win-core-com-l1-1-0.dll!CoCreateInstance` (`0x10069094`)
//!      with `CLSID_LPCMByteStreamPlugin` (`0x10003fe4` =
//!      `{3ffb3b8c-eb99-472b-8902-e1c1b05f07cf}`), `pUnkOuter = NULL`,
//!      `dwClsContext = CLSCTX_INPROC_SERVER (1)`, `riid`, `ppvHandler`.
//!    - Retail x64 `combase.dll` (SHA-256
//!      `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!      `CoCreateInstance` (`0x180056fa0`) returns `E_INVALIDARG` (`0x80070057`)
//!      when `ppvHandler == NULL`.
//!    - Retail `mfnetcore.dll` `10.0.22621.1` (MSDL `EDEC7FB6e6000`, SHA-256
//!      `c030ed4786c7c4aca5cb32c5dcc7bd3cf0e23a42ddc3bcabca9fd837730ea344`,
//!      `ImageBase 0x10000000`) implements `CLSID_LPCMByteStreamPlugin`
//!      (`0x1000b15c`, ATL object map `0x100d2180`, creator `0x10071a00`):
//!      - `CLPCMByteStreamPlugin` ATL interface map (`0x10007970`): exposes
//!        `IID_IUnknown` and `IID_IMFByteStreamHandler`
//!        (`{bb420aa4-765b-4a1f-91fe-d6a8a143924c}`, `0x10015288`), 7-slot
//!        public SDK COM vtable (`0x10006bbc`).
//!      - `GetMaxNumberOfBytesRequiredForResolution` (`0x100b0c90`): null
//!        `pqwBytes` returns `E_POINTER` (`0x80004003`); otherwise writes `0`
//!        and returns `S_OK`.
//!      - `CancelObjectCreation` (`0x1004e920`): returns `E_NOTIMPL` (`0x80004001`).
//!      - `BeginCreateObject` (`0x100b0b40`): null `pByteStream` or `pCallback`
//!        returns `E_INVALIDARG` (`0x80070057`); creates & opens
//!        `CLPCMBytewiseMediaSource` synchronously, zeros optional
//!        `*ppIUnknownCancelCookie`, and invokes `pCallback` on success.
//!      - `EndCreateObject` (`0x100b0c20`): null `pResult`, `pObjectType`, or
//!        `ppObject` returns `E_INVALIDARG`; returns `E_UNEXPECTED`
//!        (`0x8000FFFF`) when no source is ready; writes
//!        `*pObjectType = MF_OBJECT_MEDIASOURCE (0)` and AddRef'd source.
//!      - `CLPCMBytewiseMediaSource`:
//!        - `QueryInterface` (`0x100b84a0`): exposes public Windows x64 SDK
//!          interfaces `IUnknown`, `IMFMediaEventGenerator`, `IMFMediaSource`,
//!          `IMFGetService`, `IMFRateSupport`, and `IMFRateControl` (zero
//!          undocumented structs).
//!        - `ParseMIME` (`0x100b33bf`): reads `MF_BYTESTREAM_CONTENT_TYPE`
//!          (`{fc358289-3cb6-460c-a424-b6681260375a}`), matches ASCII
//!          case-insensitive `"audio/L16"`, defaults `rate = 44100`,
//!          `channels = 2`, parses optional `;`-delimited `rate` (`8000..=48000`)
//!          and `channels` (`1..=10`), returning `MF_E_ASF_INVALIDDATA`
//!          (`0xC00D3A9A`) on invalid MIME/rate/channels and `E_INVALIDARG` on
//!          malformed `=` tokens (`0x10077c7b`), then builds 16-bit PCM
//!          `WAVEFORMATEX` (`wFormatTag = 1`, `wBitsPerSample = 16`,
//!          `nBlockAlign = channels * 2`, `nAvgBytesPerSec = rate * channels * 2`).
//!        - `OnGetStreamMediaType` (`0x100b1fb0`): initializes `IMFMediaType`
//!          via `MFInitMediaTypeFromWaveFormatEx`.
//!        - `OnPopulatePD` (`0x100b2380`) + `OnGetMediaDuration` (`0x100b1e80`):
//!          populates `MF_PD_MIME_TYPE`, `MF_PD_TOTAL_FILE_SIZE` (when length
//!          known), `MF_PD_AUDIO_ENCODING_BITRATE = nAvgBytesPerSec * 8`, and
//!          `MF_PD_DURATION = (length - start) * 10_000_000 / nAvgBytesPerSec`.
//!        - `OnProcessInputData` (`0x100b26a2..0x100b2772`) + `SendFrameBlock`
//!          (`0x100b39ed`): byte-swaps big-endian 16-bit `audio/L16` samples
//!          into little-endian `MFAudioFormat_PCM` and reverses frames when
//!          rate `< 0.0`, delivering ~100 ms `nBlockAlign`-aligned chunks.
//!        - `GetService` (`0x100b6490`): handles `MF_RATE_CONTROL_SERVICE`
//!          (`{866fa297-b802-4bf8-9dc9-5e3b6a9f53c9}`) for `IMFRateSupport`
//!          (`0.0..=1e6` forward, `-1e6..=0.0` reverse when seekable,
//!          `MF_E_REVERSE_UNSUPPORTED` otherwise) and `IMFRateControl`.
//!    - Security boundary: strictly local `IMFByteStream` parsing only; zero
//!      network access; remote URL schemes and UNC authorities passed as
//!      optional `pwszURL` hints are rejected with `MF_E_UNSUPPORTED_SCHEME`.
//!
//! 2. `MFCreateNSCByteStreamPlugin` (intentionally left unresolved):
//!    - Retail `mf.dll` `10.0.22621.755` (ord `#46`, RVA `0x43180`, `retl $0x8`)
//!      calls `CoCreateInstance(&CLSID_NSCByteStreamPlugin, NULL, CLSCTX_INPROC_SERVER, riid, ppvHandler)`
//!      with `CLSID_NSCByteStreamPlugin = {b084785c-dde0-4d30-8ca8-05a373e185be}`
//!      (`0x10004014`), the Windows Media Services `.nsc` multicast station
//!      announcement handler registered in `mfnetsrc.dll` (verified absent
//!      from `mfnetcore.dll`, `mfsrcsnk.dll`, `mfasfsrcsnk.dll`, `mfcore.dll`,
//!      and `mfplat.dll`).
//!    - 0 of 267 `mfnetsrc.dll` builds are hosted on MSDL, `.nsc` is a network
//!      multicast station announcement format rather than a local media
//!      container, and no local NSC/multicast media source infrastructure exists.
//!
//! # Parent wiring
//! In `crates/win32-rt/src/misc/mf.rs`:
//! - `mod nsc234;`
//! - `pub use nsc234::MFCreateLPCMByteStreamPlugin;`
//! - `// @exports MFCreateLPCMByteStreamPlugin`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use super::asf207::{is_own_com_object, CheckedDelivery, InFlight, PendingAsyncPermit};
use crate::com::private::PrivateComTable;
use crate::com::{
    com_call_slot, com_call_slot_raw, guid, register_vtable_once, ComPtr, Guid, IID_IUnknown,
};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
use crate::misc::mferror::{
    MF_E_ASF_INVALIDDATA, MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_BYTESTREAM_UNKNOWN_LENGTH,
    MF_E_INVALIDSTREAMNUMBER, MF_E_INVALID_POSITION, MF_E_INVALID_STATE_TRANSITION,
    MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_NOTACCEPTING,
    MF_E_REVERSE_UNSUPPORTED, MF_E_SHUTDOWN, MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS,
    MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_RATE, MF_E_UNSUPPORTED_SCHEME,
    MF_E_UNSUPPORTED_SERVICE, MF_E_UNSUPPORTED_TIME_FORMAT,
};
use crate::misc::mfplat::async_work::{async_extension, pin_native_result};
use crate::misc::mfplat::{
    IID_IMFAttributes, IID_IMFGetService, IID_IMFMediaEventGenerator, MFCreateEventQueue,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFInitMediaTypeFromWaveFormatEx, E_UNEXPECTED,
};
use crate::misc::mfreadwrite::{IID_IMFByteStream, MFSampleExtension_CleanPoint};
use crate::types::{
    err, BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};

use super::source_reader::{
    ME_SOURCE_SEEKED, ME_SOURCE_STARTED, ME_STREAM_SEEKED, ME_STREAM_STARTED,
};
use super::{
    check_hr, receive_com, IID_IMFMediaSource, IID_IMFMediaStream, ME_END_OF_PRESENTATION,
    ME_END_OF_STREAM, ME_MEDIA_SAMPLE, ME_NEW_STREAM, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED,
    ME_STREAM_PAUSED, ME_STREAM_STOPPED, ME_UPDATED_STREAM,
};

// ============================================================================
// Verified Retail Constants, GUIDs & Resource Bounds
// ============================================================================

/// `MF_BYTESTREAM_CONTENT_TYPE` (`mfobjects.idl`, `mfnetcore.dll` `0x1000aef4`).
const MF_BYTESTREAM_CONTENT_TYPE: Guid = guid("fc358289-3cb6-460c-a424-b6681260375a");

/// `MF_PD_DURATION` (`mfidl.idl`, `mfnetcore.dll` `0x10015518`).
const MF_PD_DURATION: Guid = guid("6c990d33-bb8e-477a-8598-0d5d96fcd88a");

/// `MF_PD_TOTAL_FILE_SIZE` (`mfidl.idl`, `mfnetcore.dll` `0x10015308`).
const MF_PD_TOTAL_FILE_SIZE: Guid = guid("6c990d34-bb8e-477a-8598-0d5d96fcd88a");

/// `MF_PD_AUDIO_ENCODING_BITRATE` (`mfidl.idl`, `mfnetcore.dll` `0x10015588`).
const MF_PD_AUDIO_ENCODING_BITRATE: Guid = guid("6c990d35-bb8e-477a-8598-0d5d96fcd88a");

/// `MF_PD_MIME_TYPE` (`mfidl.idl`, `mfnetcore.dll` `0x10015488`).
const MF_PD_MIME_TYPE: Guid = guid("6c990d37-bb8e-477a-8598-0d5d96fcd88a");

/// `MF_RATE_CONTROL_SERVICE` (`mfidl.idl`, `mfnetcore.dll` `0x10015318`).
const MF_RATE_CONTROL_SERVICE: Guid = guid("866fa297-b802-4bf8-9dc9-5e3b6a9f53c9");

/// `IID_IMFRateSupport` (`mfidl.idl`, `mfnetcore.dll` `0x1000b36c`).
const IID_IMF_RATE_SUPPORT: Guid = guid("0a9ccdbc-d797-4563-9667-94ec5d79292d");

/// `IID_IMFRateControl` (`mfidl.idl`, `mfnetcore.dll` `0x1000b37c`).
const IID_IMF_RATE_CONTROL: Guid = guid("88ddcd21-03c3-4275-91ed-55ee3929328f");

/// `MFSampleExtension_Token` (`mfapi.h`).
const MF_SAMPLE_EXTENSION_TOKEN: Guid = guid("8294da66-f328-4805-b551-00deb4c57a61");

/// `MFSampleExtension_Discontinuity` (`mfapi.h`).
const MF_SAMPLE_EXTENSION_DISCONTINUITY: Guid = guid("9cdf01d9-a0f0-43ba-b077-eaa06cbd728a");

// Source resolver flags (`mfidl.h`).
const MF_RESOLUTION_MEDIASOURCE: u32 = 0x0000_0001;
const MF_RESOLUTION_BYTESTREAM: u32 = 0x0000_0002;
const MF_RESOLUTION_IGNORE_EXTENSION: u32 = 0x0000_0010;
const MF_RESOLUTION_KEEP_ALIVE: u32 = 0x0000_0020;

// `MF_OBJECT_TYPE` values (`mfidl.h`).
const MF_OBJECT_MEDIASOURCE: u32 = 0;
const MF_OBJECT_INVALID: u32 = 2;

// `IMFByteStream` capability flags (`mfobjects.idl`).
const MFBYTESTREAM_IS_READABLE: u32 = 0x0000_0001;
const MFBYTESTREAM_IS_SEEKABLE: u32 = 0x0000_0004;

// `MFMEDIASOURCE_CHARACTERISTICS` (`mfidl.h`).
const MFMEDIASOURCE_CAN_SEEK: u32 = 0x0000_0002;
const MFMEDIASOURCE_CAN_PAUSE: u32 = 0x0000_0008;

// `MFRATE_DIRECTION` (`mfidl.h`).
const MFRATE_FORWARD: u32 = 0;
const MFRATE_REVERSE: u32 = 1;

// Retail `CLPCMBytewiseMediaSource` rate limits (`mfnetcore.dll` `0x10014a00` / `0x10014a04`).
const LPCM_MAX_ABS_RATE: f32 = 1_000_000.0;

// Retail `CLPCMBytewiseMediaSource::ParseMIME` bounds (`mfnetcore.dll` `0x100b35da..0x100b36b5`).
const LPCM_DEFAULT_RATE: u32 = 44_100;
const LPCM_MIN_RATE: u32 = 8_000;
const LPCM_MAX_RATE: u32 = 48_000;
const LPCM_DEFAULT_CHANNELS: u16 = 2;
const LPCM_MIN_CHANNELS: u16 = 1;
const LPCM_MAX_CHANNELS: u16 = 10;
const LPCM_BITS_PER_SAMPLE: u16 = 16;

// Win64 `PROPVARIANT` layout (`propidlbase.h`).
const PROPVARIANT_SIZE: usize = 24;
const VT_EMPTY: u16 = 0;
const VT_I8: u16 = 20;

const HNS_PER_SEC: u64 = 10_000_000;

// Bounded resource limits.
const MAX_URL_CHARS: usize = 32_768;
const MAX_MIME_CHARS: usize = 4_096;
const MAX_CHUNK_BYTES: usize = 1_048_576;
const MAX_LIVE_PLUGINS: usize = 1_024;
const MAX_LIVE_SOURCES: usize = 1_024;
const MAX_LIVE_STREAMS: usize = 1_024;

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Multi-Interface Private COM Table for `CLPCMBytewiseMediaSource`
// ============================================================================

/// 4-interface guest-visible COM header for `CLPCMBytewiseMediaSource`:
/// - slot 0 (`+0x00`): `IMFMediaSource` / `IMFMediaEventGenerator` / `IUnknown`
/// - slot 1 (`+0x08`): `IMFGetService`
/// - slot 2 (`+0x10`): `IMFRateSupport`
/// - slot 3 (`+0x18`): `IMFRateControl`
/// Zero Rust ownership, refcounts, or mutable state live in guest memory.
const SOURCE_IFACE_COUNT: usize = 4;
const SOURCE_IFACE_SOURCE: usize = 0;
const SOURCE_IFACE_SERVICE: usize = 1;
const SOURCE_IFACE_RATE_SUPPORT: usize = 2;
const SOURCE_IFACE_RATE_CONTROL: usize = 3;

struct SourceComEntry {
    header: Box<[usize; SOURCE_IFACE_COUNT]>,
    expected_vtbl: [usize; SOURCE_IFACE_COUNT],
    refs: u32,
    state: Arc<LpcmSourceState>,
}

struct LpcmSourceTable {
    max_entries: usize,
    entries: Mutex<HashMap<usize, SourceComEntry>>,
}

impl LpcmSourceTable {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[inline]
    unsafe fn header_intact(entry: &SourceComEntry) -> bool {
        let ptr = (&*entry.header as *const [usize; SOURCE_IFACE_COUNT]).cast::<usize>();
        inaccessible(
            ptr as usize,
            size_of::<[usize; SOURCE_IFACE_COUNT]>(),
            false,
        )
        .is_none()
            && ptr.cast::<[usize; SOURCE_IFACE_COUNT]>().read_unaligned() == entry.expected_vtbl
    }

    #[inline]
    fn base_from_iface(this: *mut c_void, iface_slot: usize) -> Option<usize> {
        let addr = this as usize;
        let offset = iface_slot * size_of::<usize>();
        if addr <= offset {
            return None;
        }
        Some(addr - offset)
    }

    fn alloc(&self, state: Arc<LpcmSourceState>) -> Result<*mut c_void, HRESULT> {
        let expected_vtbl = [
            lpcm_source_vtable() as usize,
            lpcm_service_vtable() as usize,
            lpcm_rate_support_vtable() as usize,
            lpcm_rate_control_vtable() as usize,
        ];
        let header = Box::new(expected_vtbl);
        let addr = header.as_ptr() as usize;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= self.max_entries || map.try_reserve(1).is_err() {
            return Err(E_OUTOFMEMORY);
        }
        map.insert(
            addr,
            SourceComEntry {
                header,
                expected_vtbl,
                refs: 1,
                state,
            },
        );
        Ok(addr as *mut c_void)
    }

    fn contains_any_iface(&self, addr: usize) -> bool {
        let hdr_len = size_of::<[usize; SOURCE_IFACE_COUNT]>();
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| addr >= base && addr < base.saturating_add(hdr_len))
    }

    fn overlaps_any(&self, addr: usize, len: usize) -> bool {
        if len == 0 {
            return false;
        }
        let hdr_len = size_of::<[usize; SOURCE_IFACE_COUNT]>();
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&base| spans_overlap(addr, len, base, hdr_len))
    }

    unsafe fn pin(
        &self,
        this: *mut c_void,
        iface_slot: usize,
    ) -> Option<(usize, Arc<LpcmSourceState>)> {
        let base = Self::base_from_iface(this, iface_slot)?;
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&base)?;
        if entry.refs == 0 || !Self::header_intact(entry) {
            return None;
        }
        Some((base, Arc::clone(&entry.state)))
    }

    unsafe fn add_ref_base(&self, base: usize) -> u32 {
        if base == 0 {
            return 0;
        }
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&base) else {
            return 0;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return 0;
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return 0;
        };
        entry.refs = next;
        entry.refs
    }

    unsafe fn add_ref(&self, this: *mut c_void, iface_slot: usize) -> u32 {
        let Some(base) = Self::base_from_iface(this, iface_slot) else {
            return 0;
        };
        self.add_ref_base(base)
    }

    unsafe fn release_base(&self, base: usize) -> (u32, Option<Arc<LpcmSourceState>>) {
        if base == 0 {
            return (0, None);
        }
        let removed = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = map.get_mut(&base) else {
                return (0, None);
            };
            if entry.refs == 0 || !Self::header_intact(entry) {
                return (0, None);
            }
            if entry.refs > 1 {
                entry.refs -= 1;
                return (entry.refs, None);
            }
            map.remove(&base)
        };
        match removed {
            Some(SourceComEntry { header, state, .. }) => {
                drop(header);
                (0, Some(state))
            }
            None => (0, None),
        }
    }

    unsafe fn release(
        &self,
        this: *mut c_void,
        iface_slot: usize,
    ) -> (u32, Option<Arc<LpcmSourceState>>) {
        let Some(base) = Self::base_from_iface(this, iface_slot) else {
            return (0, None);
        };
        self.release_base(base)
    }

    unsafe fn query_interface(
        &self,
        this: *mut c_void,
        iface_slot: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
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

        let Some(base) = Self::base_from_iface(this, iface_slot) else {
            return E_INVALIDARG;
        };
        let target_slot = if iid == IID_IUnknown
            || iid == IID_IMFMediaEventGenerator
            || iid == IID_IMFMediaSource
        {
            Some(SOURCE_IFACE_SOURCE)
        } else if iid == IID_IMFGetService {
            Some(SOURCE_IFACE_SERVICE)
        } else if iid == IID_IMF_RATE_SUPPORT {
            Some(SOURCE_IFACE_RATE_SUPPORT)
        } else if iid == IID_IMF_RATE_CONTROL {
            Some(SOURCE_IFACE_RATE_CONTROL)
        } else {
            None
        };

        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&base) else {
            return E_INVALIDARG;
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return E_INVALIDARG;
        }
        let Some(slot) = target_slot else {
            return E_NOINTERFACE;
        };
        let Some(next) = entry.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        // The initial check excluded all live headers. No callback intervenes,
        // and writable_guest would lock this same source table again.
        if inaccessible(ppv as usize, size_of::<*mut c_void>(), true).is_some() {
            return E_POINTER;
        }
        entry.refs = next;
        let out_ptr = (base + slot * size_of::<usize>()) as *mut c_void;
        drop(map);
        ppv.write_unaligned(out_ptr);
        S_OK
    }

    unsafe fn add_ref_for_slot(
        &self,
        base: usize,
        target_slot: usize,
    ) -> Result<*mut c_void, HRESULT> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&base) else {
            return Err(E_INVALIDARG);
        };
        if entry.refs == 0 || !Self::header_intact(entry) {
            return Err(E_INVALIDARG);
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return Err(E_OUTOFMEMORY);
        };
        entry.refs = next;
        Ok((base + target_slot * size_of::<usize>()) as *mut c_void)
    }
}

static LIVE_LPCM_PLUGINS: LazyLock<PrivateComTable<LpcmPluginState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_PLUGINS));
static LIVE_LPCM_SOURCES: LazyLock<LpcmSourceTable> =
    LazyLock::new(|| LpcmSourceTable::new(MAX_LIVE_SOURCES));
static LIVE_LPCM_STREAMS: LazyLock<PrivateComTable<LpcmStreamHandle>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_STREAMS));

// ============================================================================
// Checked Guest Memory, URL Hint Boundary & Callback Revalidation Helpers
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
    LIVE_LPCM_PLUGINS.overlaps_any(addr, len)
        || LIVE_LPCM_SOURCES.overlaps_any(addr, len)
        || LIVE_LPCM_STREAMS.overlaps_any(addr, len)
}

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    let addr = ptr as usize;
    let len = size_of::<T>();
    !ptr.is_null() && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_guest<T>(ptr: *mut T) -> bool {
    let addr = ptr as usize;
    let len = size_of::<T>();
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

/// Rejects remote network URL schemes and UNC/remote authorities so local
/// byte-stream resolution never touches remote network resources.
fn reject_network_url_hint(url: &str) -> Result<(), HRESULT> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err(MF_E_UNSUPPORTED_SCHEME);
    }
    let bytes = trimmed.as_bytes();
    let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if is_drive {
        return Ok(());
    }
    if let Some(colon) = trimmed.find(':') {
        let prefix = &trimmed[..colon];
        if !prefix.is_empty()
            && !prefix.contains('/')
            && !prefix.contains('\\')
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            if !prefix.eq_ignore_ascii_case("file") {
                return Err(MF_E_UNSUPPORTED_SCHEME);
            }
            let after = &trimmed[colon + 1..];
            if let Some(rest) = after
                .strip_prefix("//")
                .or_else(|| after.strip_prefix(r"\\"))
            {
                let starts_triple_slash = (rest.starts_with('/') || rest.starts_with('\\'))
                    && rest
                        .get(1..)
                        .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'));
                let starts_localhost = rest.get(..10).is_some_and(|s| {
                    s[..9].eq_ignore_ascii_case("localhost")
                        && matches!(s.as_bytes()[9], b'/' | b'\\')
                        && rest
                            .get(10..)
                            .is_some_and(|t| !t.starts_with('/') && !t.starts_with('\\'))
                });
                let starts_drive = rest.len() >= 2
                    && rest.as_bytes()[0].is_ascii_alphabetic()
                    && rest.as_bytes()[1] == b':';
                if !starts_triple_slash && !starts_localhost && !starts_drive {
                    return Err(MF_E_UNSUPPORTED_SCHEME);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn is_lpcm_object(addr: usize) -> bool {
    LIVE_LPCM_PLUGINS.contains(addr)
        || LIVE_LPCM_SOURCES.contains_any_iface(addr)
        || LIVE_LPCM_STREAMS.contains(addr)
}

unsafe fn validate_com_slots(obj: *mut c_void, count: usize) -> Result<(), HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    for slot in 0..count {
        validated_com_method(obj, slot)?;
    }
    Ok(())
}

unsafe fn validate_async_callback(cb: *mut c_void) -> Result<(), HRESULT> {
    if cb.is_null() {
        return Err(E_INVALIDARG);
    }
    if is_own_com_object(cb) {
        return Err(E_INVALIDARG);
    }
    validate_com_slots(cb, 5)
}

unsafe fn validate_optional_unknown(unk: *mut c_void) -> Result<(), HRESULT> {
    if unk.is_null() {
        return Ok(());
    }
    validate_com_slots(unk, 3)
}

unsafe fn validate_byte_stream_slots(bs: *mut c_void) -> Result<(), HRESULT> {
    if bs.is_null() {
        return Err(E_INVALIDARG);
    }
    if is_own_com_object(bs) {
        return Err(E_INVALIDARG);
    }
    // Validate `IUnknown` (0..3) + `IMFByteStream` methods up to `IsEndOfStream` (14).
    validate_com_slots(bs, 15)
}

unsafe fn safe_release_guest_com(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(rel_fn) = validated_com_method(ptr, 2) {
        let _ = crate::call_guest8(rel_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Owned reference to a guest-supplied COM object whose vtable is revalidated
/// before every call and on drop.
struct GuestComRef(*mut c_void);

unsafe impl Send for GuestComRef {}
unsafe impl Sync for GuestComRef {}

impl GuestComRef {
    unsafe fn retain_unknown(ptr: *mut c_void) -> Result<Self, HRESULT> {
        validate_com_slots(ptr, 3)?;
        let add_ref = validated_com_method(ptr, 1)?;
        let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        let guard = Self(ptr);
        validate_com_slots(ptr, 3)?;
        Ok(guard)
    }

    unsafe fn query_byte_stream(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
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
        if is_own_com_object(bs_out) {
            return Err(E_INVALIDARG);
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

// ============================================================================
// Verified `audio/L16` MIME Parser (`mfnetcore.dll` `0x100b33bf..0x100b397f`)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
struct LpcmFormat {
    mime_raw: String,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    block_align: u16,
    avg_bytes_per_sec: u32,
    chunk_bytes: usize,
}

impl LpcmFormat {
    fn wave_format_ex_bytes(&self) -> [u8; 18] {
        let mut wfx = [0u8; 18];
        wfx[0..2].copy_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
        wfx[2..4].copy_from_slice(&self.channels.to_le_bytes());
        wfx[4..8].copy_from_slice(&self.sample_rate.to_le_bytes());
        wfx[8..12].copy_from_slice(&self.avg_bytes_per_sec.to_le_bytes());
        wfx[12..14].copy_from_slice(&self.block_align.to_le_bytes());
        wfx[14..16].copy_from_slice(&self.bits_per_sample.to_le_bytes());
        wfx[16..18].copy_from_slice(&0u16.to_le_bytes()); // cbSize = 0
        wfx
    }
}

fn parse_lpcm_mime(raw: &str) -> Result<LpcmFormat, HRESULT> {
    let mut parts = raw.split(';');
    let primary = parts.next().unwrap_or("").trim();
    if primary.contains('=') {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    if !primary.eq_ignore_ascii_case("audio/L16") {
        return Err(MF_E_ASF_INVALIDDATA);
    }

    let mut sample_rate = LPCM_DEFAULT_RATE;
    let mut channels = LPCM_DEFAULT_CHANNELS;

    for segment in parts {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        let Some((key_raw, val_raw)) = seg.split_once('=') else {
            continue;
        };
        if val_raw.contains('=') {
            // Retail tokenizer `0x10077c7b` rejects duplicate `=` inside a parameter.
            return Err(E_INVALIDARG);
        }
        let key = key_raw.trim();
        let val = val_raw.trim().trim_matches('"');
        if key.eq_ignore_ascii_case("rate") {
            let parsed = val.parse::<u32>().map_err(|_| MF_E_ASF_INVALIDDATA)?;
            if !(LPCM_MIN_RATE..=LPCM_MAX_RATE).contains(&parsed) {
                return Err(MF_E_ASF_INVALIDDATA);
            }
            sample_rate = parsed;
        } else if key.eq_ignore_ascii_case("channels") {
            let parsed = val.parse::<u32>().map_err(|_| MF_E_ASF_INVALIDDATA)?;
            if !(u32::from(LPCM_MIN_CHANNELS)..=u32::from(LPCM_MAX_CHANNELS)).contains(&parsed) {
                return Err(MF_E_ASF_INVALIDDATA);
            }
            channels = parsed as u16;
        }
    }

    let block_align = channels * (LPCM_BITS_PER_SAMPLE / 8);
    let avg_bytes_per_sec = sample_rate * u32::from(block_align);
    let raw_chunk =
        (avg_bytes_per_sec as usize / 10).clamp(usize::from(block_align), MAX_CHUNK_BYTES);
    let aligned_chunk = (raw_chunk / usize::from(block_align)) * usize::from(block_align);
    let chunk_bytes = aligned_chunk.max(usize::from(block_align));

    Ok(LpcmFormat {
        mime_raw: raw.to_string(),
        sample_rate,
        channels,
        bits_per_sample: LPCM_BITS_PER_SAMPLE,
        block_align,
        avg_bytes_per_sec,
        chunk_bytes,
    })
}

/// Converts big-endian 16-bit `audio/L16` samples in-place to little-endian
/// `MFAudioFormat_PCM` (`mfnetcore.dll` `0x100b26a2..0x100b26e7`) and reverses
/// frame order when `reverse` is true (`0x100b26e8..0x100b2772`).
fn transform_l16_pcm_block(buf: &mut [u8], block_align: usize, reverse: bool) {
    let pairs = buf.len() / 2;
    for i in 0..pairs {
        buf.swap(i * 2, i * 2 + 1);
    }
    if reverse && block_align > 0 {
        let frames = buf.len() / block_align;
        for f in 0..(frames / 2) {
            let left = f * block_align;
            let right = (frames - 1 - f) * block_align;
            for b in 0..block_align {
                buf.swap(left + b, right + b);
            }
        }
    }
}

// ============================================================================
// Guest `IMFByteStream` Checked I/O Helpers
// ============================================================================

unsafe fn bs_get_capabilities(bs: *mut c_void) -> Result<u32, HRESULT> {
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

unsafe fn bs_get_length(bs: *mut c_void) -> Result<Option<u64>, HRESULT> {
    let f = validated_com_method(bs, 4)?;
    let mut len = 0u64;
    let hr = crate::call_guest8(
        f,
        bs as u64,
        (&mut len as *mut u64) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr == MF_E_BYTESTREAM_UNKNOWN_LENGTH {
        Ok(None)
    } else if hr < 0 {
        Err(hr)
    } else {
        Ok(Some(len))
    }
}

unsafe fn bs_get_position(bs: *mut c_void) -> Result<u64, HRESULT> {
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

unsafe fn bs_set_position(bs: *mut c_void, pos: u64) -> Result<(), HRESULT> {
    let f = validated_com_method(bs, 7)?;
    check_hr(crate::call_guest8(f, bs as u64, pos, 0, 0, 0, 0, 0, 0) as HRESULT)
}

unsafe fn bs_read_chunk(bs: *mut c_void, dst: &mut [u8]) -> Result<usize, HRESULT> {
    if dst.is_empty() {
        return Ok(0);
    }
    let f = validated_com_method(bs, 9)?;
    let req = u32::try_from(dst.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut got = 0u32;
    check_hr(crate::call_guest8(
        f,
        bs as u64,
        dst.as_mut_ptr() as u64,
        req as u64,
        (&mut got as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    let got_usize = got as usize;
    if got_usize > dst.len() {
        return Err(E_UNEXPECTED);
    }
    Ok(got_usize)
}

unsafe fn bs_read_content_type(bs: *mut c_void) -> Result<String, HRESULT> {
    let qi_fn = validated_com_method(bs, 0)?;
    let mut attr_raw: *mut c_void = null_mut();
    check_hr(crate::call_guest8(
        qi_fn,
        bs as u64,
        (&IID_IMFAttributes as *const Guid) as u64,
        (&mut attr_raw as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    if attr_raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    let attrs = GuestComRef(attr_raw);

    // IMFAttributes::GetStringLength (slot 11) + GetString (slot 12).
    let get_len_fn = validated_com_method(attrs.as_ptr(), 11)?;
    let mut cch = 0u32;
    check_hr(crate::call_guest8(
        get_len_fn,
        attrs.as_ptr() as u64,
        (&MF_BYTESTREAM_CONTENT_TYPE as *const Guid) as u64,
        (&mut cch as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    let len = cch as usize;
    if len == 0 {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    if len > MAX_MIME_CHARS {
        return Err(E_OUTOFMEMORY);
    }
    let mut buf = vec![0u16; len + 1];
    let mut written = 0u32;
    let get_str_fn = validated_com_method(attrs.as_ptr(), 12)?;
    check_hr(crate::call_guest8(
        get_str_fn,
        attrs.as_ptr() as u64,
        (&MF_BYTESTREAM_CONTENT_TYPE as *const Guid) as u64,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        (&mut written as *mut u32) as u64,
        0,
        0,
        0,
    ) as HRESULT)?;
    let actual = (written as usize).min(len);
    let nul_pos = buf[..actual].iter().position(|&c| c == 0).unwrap_or(actual);
    Ok(String::from_utf16_lossy(&buf[..nul_pos]))
}

// ============================================================================
// `CLPCMBytewiseMediaSource` & `IMFMediaStream`
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourcePhase {
    Stopped,
    Started,
    Paused,
    Shutdown,
}

struct SourceRuntimeState {
    phase: SourcePhase,
    stream: Option<Arc<GuestComRef>>,
    stream_created: bool,
    stream_selected: bool,
    cursor_byte: u64,
    discontinuity: bool,
    eos_sent: bool,
    rate: f32,
    thinned: bool,
}

struct LpcmSourceState {
    cursor_busy: AtomicBool,
    format: LpcmFormat,
    is_seekable: bool,
    data_start: u64,
    data_end: Option<u64>,
    duration_hns: Option<i64>,
    descriptor: ComPtr,
    stream_descriptor: ComPtr,
    events: ComPtr,
    stream_events: ComPtr,
    runtime: Mutex<SourceRuntimeState>,
}

struct LpcmStreamHandle {
    source_base: usize,
    source: Arc<LpcmSourceState>,
}

impl Drop for LpcmStreamHandle {
    fn drop(&mut self) {
        unsafe {
            let (_, dropped) = LIVE_LPCM_SOURCES.release_base(self.source_base);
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

fn bytes_to_hns(byte_delta: u64, avg_bytes_per_sec: u32) -> i64 {
    let ticks = u128::from(byte_delta) * u128::from(HNS_PER_SEC) / u128::from(avg_bytes_per_sec);
    ticks.min(i64::MAX as u128) as i64
}

fn hns_to_aligned_byte_offset(
    hns: i64,
    data_start: u64,
    data_end: Option<u64>,
    avg_bytes_per_sec: u32,
    block_align: u16,
) -> u64 {
    let raw_delta = (u128::from(hns.max(0) as u64) * u128::from(avg_bytes_per_sec)
        / u128::from(HNS_PER_SEC))
    .min(u128::from(u64::MAX)) as u64;
    let align = u64::from(block_align);
    let aligned_delta = (raw_delta / align) * align;
    let pos = data_start.saturating_add(aligned_delta);
    match data_end {
        Some(end) => {
            let max_aligned = data_start + ((end.saturating_sub(data_start)) / align) * align;
            pos.min(max_aligned)
        }
        None => pos,
    }
}

unsafe fn open_lpcm_media_source(bs: GuestComRef) -> Result<ComPtr, HRESULT> {
    let caps = bs_get_capabilities(bs.as_ptr())?;
    if (caps & MFBYTESTREAM_IS_READABLE) == 0 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    let is_seekable = (caps & MFBYTESTREAM_IS_SEEKABLE) != 0;

    let mime_raw = bs_read_content_type(bs.as_ptr())?;
    let format = parse_lpcm_mime(&mime_raw)?;

    let data_start = if is_seekable {
        0u64
    } else {
        bs_get_position(bs.as_ptr())?
    };
    let data_end = bs_get_length(bs.as_ptr())?;
    let duration_hns = data_end.map(|end| {
        let span = end.saturating_sub(data_start);
        bytes_to_hns(span, format.avg_bytes_per_sec)
    });

    // Build `IMFMediaType` via `MFInitMediaTypeFromWaveFormatEx` (`0x100b20c9`).
    let wfx = format.wave_format_ex_bytes();
    let mt = receive_com(|out| MFCreateMediaType(out))?;
    check_hr(MFInitMediaTypeFromWaveFormatEx(
        mt.as_ptr(),
        wfx.as_ptr(),
        wfx.len() as u32,
    ))?;

    // Stream descriptor 0 with current media type set.
    let sd = receive_com(|out| MFCreateStreamDescriptor(0, 1, &mt.as_ptr(), out))?;
    let handler = receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as u64, 0, 0))?;
    check_hr(com_call_slot(
        handler.as_ptr(),
        6,
        mt.as_usize() as u64,
        0,
        0,
    ))?;

    // Presentation descriptor with stream 0 selected by default.
    let pd = receive_com(|out| MFCreatePresentationDescriptor(1, &sd.as_ptr(), out))?;
    check_hr(com_call_slot(pd.as_ptr(), 35, 0, 0, 0))?;

    // Retail `OnPopulatePD` (`0x100b2380..0x100b25db`):
    // `MF_PD_MIME_TYPE`, `MF_PD_TOTAL_FILE_SIZE`, `MF_PD_AUDIO_ENCODING_BITRATE`, `MF_PD_DURATION`.
    let mime_wide: Vec<u16> = format.mime_raw.encode_utf16().chain([0]).collect();
    check_hr(com_call_slot(
        pd.as_ptr(),
        25,
        &MF_PD_MIME_TYPE as *const Guid as u64,
        mime_wide.as_ptr() as u64,
        0,
    ))?;
    if let Some(end) = data_end {
        check_hr(com_call_slot(
            pd.as_ptr(),
            22,
            &MF_PD_TOTAL_FILE_SIZE as *const Guid as u64,
            end,
            0,
        ))?;
    }
    let bitrate = format.avg_bytes_per_sec.saturating_mul(8);
    check_hr(com_call_slot(
        pd.as_ptr(),
        21,
        &MF_PD_AUDIO_ENCODING_BITRATE as *const Guid as u64,
        bitrate as u64,
        0,
    ))?;
    if let Some(dur) = duration_hns {
        check_hr(com_call_slot(
            pd.as_ptr(),
            22,
            &MF_PD_DURATION as *const Guid as u64,
            dur as u64,
            0,
        ))?;
    }

    let events = receive_com(|out| MFCreateEventQueue(out))?;
    let stream_events = receive_com(|out| MFCreateEventQueue(out))?;

    let state = Arc::new(LpcmSourceState {
        cursor_busy: AtomicBool::new(false),
        format,
        is_seekable,
        data_start,
        data_end,
        duration_hns,
        descriptor: pd,
        stream_descriptor: sd,
        events,
        stream_events,
        runtime: Mutex::new(SourceRuntimeState {
            phase: SourcePhase::Stopped,
            stream: Some(Arc::new(bs)),
            stream_created: false,
            stream_selected: true,
            cursor_byte: data_start,
            discontinuity: true,
            eos_sent: false,
            rate: 1.0,
            thinned: false,
        }),
    });

    let raw = LIVE_LPCM_SOURCES.alloc(state)?;
    ComPtr::from_raw(raw).ok_or(E_UNEXPECTED)
}

unsafe fn alloc_stream_wrapper(
    source_base: usize,
    source: &Arc<LpcmSourceState>,
) -> Result<*mut c_void, HRESULT> {
    if LIVE_LPCM_SOURCES.add_ref_base(source_base) == 0 {
        return Err(MF_E_SHUTDOWN);
    }
    let handle = Arc::new(LpcmStreamHandle {
        source_base,
        source: Arc::clone(source),
    });
    LIVE_LPCM_STREAMS.alloc(lpcm_stream_vtable(), handle)
}

unsafe fn validate_start_pd(pd: *mut c_void) -> Result<bool, HRESULT> {
    if pd.is_null() {
        return Err(E_POINTER);
    }
    if is_own_com_object(pd) {
        return Err(E_INVALIDARG);
    }
    let get_count_fn = validated_com_method(pd, 33)?;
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
    if count != 1 {
        return Err(E_INVALIDARG);
    }
    let mut selected = 0i32;
    let mut sd_raw: *mut c_void = null_mut();
    let get_by_idx_fn = validated_com_method(pd, 34)?;
    check_hr(crate::call_guest8(
        get_by_idx_fn,
        pd as u64,
        0,
        (&mut selected as *mut i32) as u64,
        (&mut sd_raw as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT)?;
    if sd_raw.is_null() || is_own_com_object(sd_raw) {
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
    if id != 0 {
        return Err(MF_E_INVALIDSTREAMNUMBER);
    }
    if selected == 0 {
        return Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED);
    }
    Ok(true)
}

// ============================================================================
// `IMFMediaSource` (13-slot vtable, interface slot 0)
// ============================================================================

unsafe extern "win64" fn lpcm_source_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_SOURCES.query_interface(this, SOURCE_IFACE_SOURCE, riid, ppv)
}

unsafe extern "win64" fn lpcm_source_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_SOURCES.add_ref(this, SOURCE_IFACE_SOURCE)
}

unsafe extern "win64" fn lpcm_source_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_SOURCES.release(this, SOURCE_IFACE_SOURCE);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_source_get_event(
    this: *mut c_void,
    flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        pp_event.write_unaligned(null_mut());
        return MF_E_SHUTDOWN;
    }
    let mut ev_raw: *mut c_void = null_mut();
    let hr = com_call_slot(
        source.events.as_ptr(),
        3,
        flags as u64,
        (&mut ev_raw as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        let _ = write_checked(pp_event, null_mut());
        return hr;
    }
    if write_checked(pp_event, ev_raw).is_err() {
        drop(ComPtr::from_raw(ev_raw));
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn lpcm_source_begin_get_event(
    this: *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if callback.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    com_call_slot(source.events.as_ptr(), 4, callback as u64, state as u64, 0)
}

unsafe extern "win64" fn lpcm_source_end_get_event(
    this: *mut c_void,
    result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if result.is_null() {
        pp_event.write_unaligned(null_mut());
        return E_POINTER;
    }
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        pp_event.write_unaligned(null_mut());
        return MF_E_SHUTDOWN;
    }
    let mut ev_raw: *mut c_void = null_mut();
    let hr = com_call_slot(
        source.events.as_ptr(),
        5,
        result as u64,
        (&mut ev_raw as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        let _ = write_checked(pp_event, null_mut());
        return hr;
    }
    if write_checked(pp_event, ev_raw).is_err() {
        drop(ComPtr::from_raw(ev_raw));
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn lpcm_source_queue_event(
    this: *mut c_void,
    met: u32,
    ext: *const Guid,
    status: HRESULT,
    value: *const u8,
) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    let ext_guid = if ext.is_null() {
        Guid::ZERO
    } else {
        match read_guest_guid(ext) {
            Ok(g) => g,
            Err(hr) => return hr,
        }
    };
    let value_copy = if value.is_null() {
        None
    } else {
        if inaccessible(value as usize, PROPVARIANT_SIZE, false).is_some() {
            return E_POINTER;
        }
        let mut buf = [0u8; PROPVARIANT_SIZE];
        std::ptr::copy_nonoverlapping(value, buf.as_mut_ptr(), PROPVARIANT_SIZE);
        Some(buf)
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    queue_event_var(
        &source.events,
        met,
        &ext_guid,
        status,
        value_copy.as_ref().map_or(null(), |b| b.as_ptr()),
    )
}

unsafe extern "win64" fn lpcm_source_get_characteristics(
    this: *mut c_void,
    pdw_characteristics: *mut u32,
) -> HRESULT {
    if !writable_guest(pdw_characteristics) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    let mut caps = MFMEDIASOURCE_CAN_PAUSE;
    if source.is_seekable {
        caps |= MFMEDIASOURCE_CAN_SEEK;
    }
    pdw_characteristics.write_unaligned(caps);
    S_OK
}

unsafe extern "win64" fn lpcm_source_create_pd(
    this: *mut c_void,
    pp_pd: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_pd) {
        return E_POINTER;
    }
    pp_pd.write_unaligned(null_mut());
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    let mut cloned: *mut c_void = null_mut();
    let hr = com_call_slot(
        source.descriptor.as_ptr(),
        37,
        (&mut cloned as *mut *mut c_void) as u64,
        0,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if write_checked(pp_pd, cloned).is_err() {
        let _ = ComPtr::from_raw(cloned);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn lpcm_source_start(
    this: *mut c_void,
    p_pd: *mut c_void,
    p_time_format: *const Guid,
    p_start_pos: *const u8,
) -> HRESULT {
    let Some((source_base, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    if !p_time_format.is_null() {
        let fmt = match read_guest_guid(p_time_format) {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        if fmt != Guid::ZERO {
            return MF_E_UNSUPPORTED_TIME_FORMAT;
        }
    }
    if p_start_pos.is_null()
        || inaccessible(p_start_pos as usize, PROPVARIANT_SIZE, false).is_some()
    {
        return E_POINTER;
    }
    let mut pv_bytes = [0u8; PROPVARIANT_SIZE];
    std::ptr::copy_nonoverlapping(p_start_pos, pv_bytes.as_mut_ptr(), PROPVARIANT_SIZE);
    let vt = u16::from_le_bytes([pv_bytes[0], pv_bytes[1]]);
    let requested_pos = match vt {
        VT_EMPTY => None,
        VT_I8 => {
            let pos = i64::from_le_bytes(pv_bytes[8..16].try_into().unwrap());
            if pos < 0 {
                return MF_E_INVALID_POSITION;
            }
            if let Some(dur) = source.duration_hns {
                if pos > dur {
                    return MF_E_INVALID_POSITION;
                }
            }
            if !source.is_seekable {
                return MF_E_BYTESTREAM_NOT_SEEKABLE;
            }
            Some(pos)
        }
        _ => return E_INVALIDARG,
    };

    let Some(_operation) = InFlight::enter(&source.cursor_busy) else {
        return MF_E_INVALID_STATE_TRANSITION;
    };
    if let Err(hr) = validate_start_pd(p_pd) {
        return hr;
    }

    let (is_seek, first_start, start_hns, stream_wrapper) = {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        let stream_wrapper = match alloc_stream_wrapper(source_base, &source) {
            Ok(w) => w,
            Err(hr) => return hr,
        };
        let was_active = matches!(rt.phase, SourcePhase::Started | SourcePhase::Paused);
        let is_seek = was_active && requested_pos.is_some();
        let first_start = !rt.stream_created;
        rt.stream_created = true;
        rt.stream_selected = true;
        if let Some(pos_hns) = requested_pos {
            rt.cursor_byte = hns_to_aligned_byte_offset(
                pos_hns,
                source.data_start,
                source.data_end,
                source.format.avg_bytes_per_sec,
                source.format.block_align,
            );
            rt.discontinuity = true;
            rt.eos_sent = false;
        } else if rt.phase == SourcePhase::Stopped {
            if source.is_seekable {
                rt.cursor_byte = source.data_start;
            }
            rt.discontinuity = true;
            rt.eos_sent = false;
        }
        let start_hns = bytes_to_hns(
            rt.cursor_byte.saturating_sub(source.data_start),
            source.format.avg_bytes_per_sec,
        );
        rt.phase = SourcePhase::Started;
        (is_seek, first_start, start_hns, stream_wrapper)
    };
    let stream_event_type = if first_start {
        ME_NEW_STREAM
    } else {
        ME_UPDATED_STREAM
    };
    let hr = queue_event_unk(
        &source.events,
        stream_event_type,
        &Guid::ZERO,
        S_OK,
        stream_wrapper,
    );
    let (_, dropped) = LIVE_LPCM_STREAMS.release(stream_wrapper);
    drop(dropped);
    if hr < 0 {
        return hr;
    }

    let start_pv = time_variant_i8(start_hns);
    let src_ev = if is_seek {
        ME_SOURCE_SEEKED
    } else {
        ME_SOURCE_STARTED
    };
    let strm_ev = if is_seek {
        ME_STREAM_SEEKED
    } else {
        ME_STREAM_STARTED
    };
    let hr = queue_event_var(&source.events, src_ev, &Guid::ZERO, S_OK, start_pv.as_ptr());
    if hr < 0 {
        return hr;
    }
    queue_event_var(
        &source.stream_events,
        strm_ev,
        &Guid::ZERO,
        S_OK,
        start_pv.as_ptr(),
    )
}

unsafe extern "win64" fn lpcm_source_stop(this: *mut c_void) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    let stream_active = {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.phase = SourcePhase::Stopped;
        if source.is_seekable {
            rt.cursor_byte = source.data_start;
        }
        rt.discontinuity = true;
        rt.eos_sent = false;
        rt.stream_created
    };
    let hr = queue_event_var(&source.events, ME_SOURCE_STOPPED, &Guid::ZERO, S_OK, null());
    if hr < 0 {
        return hr;
    }
    if stream_active {
        return queue_event_var(
            &source.stream_events,
            ME_STREAM_STOPPED,
            &Guid::ZERO,
            S_OK,
            null(),
        );
    }
    S_OK
}

unsafe extern "win64" fn lpcm_source_pause(this: *mut c_void) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        match rt.phase {
            SourcePhase::Shutdown => return MF_E_SHUTDOWN,
            SourcePhase::Started => rt.phase = SourcePhase::Paused,
            SourcePhase::Stopped | SourcePhase::Paused => return MF_E_INVALID_STATE_TRANSITION,
        }
    }
    let hr = queue_event_var(&source.events, ME_SOURCE_PAUSED, &Guid::ZERO, S_OK, null());
    if hr < 0 {
        return hr;
    }
    queue_event_var(
        &source.stream_events,
        ME_STREAM_PAUSED,
        &Guid::ZERO,
        S_OK,
        null(),
    )
}

unsafe extern "win64" fn lpcm_source_shutdown(this: *mut c_void) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SOURCE) else {
        return E_INVALIDARG;
    };
    let dropped_stream = {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        rt.phase = SourcePhase::Shutdown;
        rt.stream.take()
    };
    // Drop caller's `IMFByteStream` outside internal locks.
    drop(dropped_stream);
    let _ = com_call_slot(source.stream_events.as_ptr(), 9, 0, 0, 0);
    let _ = com_call_slot(source.events.as_ptr(), 9, 0, 0, 0);
    S_OK
}

fn lpcm_source_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_source_qi as *const () as usize,
            lpcm_source_add_ref as *const () as usize,
            lpcm_source_release as *const () as usize,
            lpcm_source_get_event as *const () as usize,
            lpcm_source_begin_get_event as *const () as usize,
            lpcm_source_end_get_event as *const () as usize,
            lpcm_source_queue_event as *const () as usize,
            lpcm_source_get_characteristics as *const () as usize,
            lpcm_source_create_pd as *const () as usize,
            lpcm_source_start as *const () as usize,
            lpcm_source_stop as *const () as usize,
            lpcm_source_pause as *const () as usize,
            lpcm_source_shutdown as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFGetService` (4-slot vtable, interface slot 1)
// ============================================================================

unsafe extern "win64" fn lpcm_service_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_SOURCES.query_interface(this, SOURCE_IFACE_SERVICE, riid, ppv)
}

unsafe extern "win64" fn lpcm_service_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_SOURCES.add_ref(this, SOURCE_IFACE_SERVICE)
}

unsafe extern "win64" fn lpcm_service_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_SOURCES.release(this, SOURCE_IFACE_SERVICE);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_service_get_service(
    this: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(ppv) {
        return E_POINTER;
    }
    // Snapshot both GUIDs before zeroing `*ppv` in case any inputs alias `ppv`.
    let svc = match read_guest_guid(guid_service) {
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

    let Some((base, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_SERVICE) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    if svc != MF_RATE_CONTROL_SERVICE {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    let target_slot = if iid == IID_IMF_RATE_SUPPORT {
        SOURCE_IFACE_RATE_SUPPORT
    } else if iid == IID_IMF_RATE_CONTROL {
        SOURCE_IFACE_RATE_CONTROL
    } else if iid == IID_IUnknown {
        SOURCE_IFACE_SOURCE
    } else {
        return E_NOINTERFACE;
    };
    let ptr = match LIVE_LPCM_SOURCES.add_ref_for_slot(base, target_slot) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv, ptr).is_err() {
        let (_, dropped) = LIVE_LPCM_SOURCES.release_base(base);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

fn lpcm_service_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_service_qi as *const () as usize,
            lpcm_service_add_ref as *const () as usize,
            lpcm_service_release as *const () as usize,
            lpcm_service_get_service as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFRateSupport` (6-slot vtable, interface slot 2)
// ============================================================================

fn validate_rate(source: &LpcmSourceState, rate: f32) -> (HRESULT, Option<f32>) {
    if !rate.is_finite() {
        return (MF_E_UNSUPPORTED_RATE, None);
    }
    if rate < 0.0 && !source.is_seekable {
        return (MF_E_REVERSE_UNSUPPORTED, Some(0.0));
    }
    if rate.abs() > LPCM_MAX_ABS_RATE {
        let nearest = if rate.is_sign_negative() {
            -LPCM_MAX_ABS_RATE
        } else {
            LPCM_MAX_ABS_RATE
        };
        return (MF_E_UNSUPPORTED_RATE, Some(nearest));
    }
    (S_OK, Some(rate))
}

unsafe extern "win64" fn lpcm_rate_sup_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_SOURCES.query_interface(this, SOURCE_IFACE_RATE_SUPPORT, riid, ppv)
}

unsafe extern "win64" fn lpcm_rate_sup_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_SOURCES.add_ref(this, SOURCE_IFACE_RATE_SUPPORT)
}

unsafe extern "win64" fn lpcm_rate_sup_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_SOURCES.release(this, SOURCE_IFACE_RATE_SUPPORT);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_rate_get_slowest(
    this: *mut c_void,
    direction: u32,
    _thin: BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    if !writable_guest(pfl_rate) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_RATE_SUPPORT) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    match direction {
        MFRATE_FORWARD => {
            pfl_rate.write_unaligned(0.0f32);
            S_OK
        }
        MFRATE_REVERSE => {
            if !source.is_seekable {
                return MF_E_REVERSE_UNSUPPORTED;
            }
            pfl_rate.write_unaligned(0.0f32);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn lpcm_rate_get_fastest(
    this: *mut c_void,
    direction: u32,
    _thin: BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    if !writable_guest(pfl_rate) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_RATE_SUPPORT) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    match direction {
        MFRATE_FORWARD => {
            pfl_rate.write_unaligned(LPCM_MAX_ABS_RATE);
            S_OK
        }
        MFRATE_REVERSE => {
            if !source.is_seekable {
                return MF_E_REVERSE_UNSUPPORTED;
            }
            pfl_rate.write_unaligned(-LPCM_MAX_ABS_RATE);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn lpcm_rate_is_supported(
    this: *mut c_void,
    _thin: BOOL,
    fl_rate: f32,
    pfl_nearest: *mut f32,
) -> HRESULT {
    if !pfl_nearest.is_null() && !writable_guest(pfl_nearest) {
        return E_POINTER;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_RATE_SUPPORT) else {
        return E_INVALIDARG;
    };
    if source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        return MF_E_SHUTDOWN;
    }
    let (hr, nearest) = validate_rate(&source, fl_rate);
    if !pfl_nearest.is_null() {
        if let Some(val) = nearest {
            pfl_nearest.write_unaligned(val);
        }
    }
    hr
}
crate::win64_bridge!(fn lpcm_rate_is_supported(*mut c_void, BOOL, f32, *mut f32) -> HRESULT);

fn lpcm_rate_support_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_rate_sup_qi as *const () as usize,
            lpcm_rate_sup_add_ref as *const () as usize,
            lpcm_rate_sup_release as *const () as usize,
            lpcm_rate_get_slowest as *const () as usize,
            lpcm_rate_get_fastest as *const () as usize,
            crate::bridge_entry!(lpcm_rate_is_supported) as usize,
        ]
    })
}

// ============================================================================
// `IMFRateControl` (5-slot vtable, interface slot 3)
// ============================================================================

unsafe extern "win64" fn lpcm_rate_ctl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_SOURCES.query_interface(this, SOURCE_IFACE_RATE_CONTROL, riid, ppv)
}

unsafe extern "win64" fn lpcm_rate_ctl_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_SOURCES.add_ref(this, SOURCE_IFACE_RATE_CONTROL)
}

unsafe extern "win64" fn lpcm_rate_ctl_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_SOURCES.release(this, SOURCE_IFACE_RATE_CONTROL);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_rate_set_rate(
    this: *mut c_void,
    thin: BOOL,
    fl_rate: f32,
) -> HRESULT {
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_RATE_CONTROL) else {
        return E_INVALIDARG;
    };
    let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if rt.phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let (hr, _) = validate_rate(&source, fl_rate);
    if hr < 0 {
        return hr;
    }
    rt.rate = fl_rate;
    rt.thinned = thin != 0;
    S_OK
}
crate::win64_bridge!(fn lpcm_rate_set_rate(*mut c_void, BOOL, f32) -> HRESULT);

unsafe extern "win64" fn lpcm_rate_get_rate(
    this: *mut c_void,
    pf_thin: *mut BOOL,
    pfl_rate: *mut f32,
) -> HRESULT {
    if !pf_thin.is_null() && !writable_guest(pf_thin) {
        return E_POINTER;
    }
    if !pfl_rate.is_null() && !writable_guest(pfl_rate) {
        return E_POINTER;
    }
    if !pf_thin.is_null()
        && !pfl_rate.is_null()
        && spans_overlap(
            pf_thin as usize,
            size_of::<BOOL>(),
            pfl_rate as usize,
            size_of::<f32>(),
        )
    {
        return E_INVALIDARG;
    }
    let Some((_, source)) = LIVE_LPCM_SOURCES.pin(this, SOURCE_IFACE_RATE_CONTROL) else {
        return E_INVALIDARG;
    };
    let rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
    if rt.phase == SourcePhase::Shutdown {
        return MF_E_SHUTDOWN;
    }
    let thin_val = if rt.thinned { 1 } else { 0 };
    let rate_val = rt.rate;
    drop(rt);
    if !pf_thin.is_null() {
        pf_thin.write_unaligned(thin_val);
    }
    if !pfl_rate.is_null() {
        pfl_rate.write_unaligned(rate_val);
    }
    S_OK
}

fn lpcm_rate_control_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_rate_ctl_qi as *const () as usize,
            lpcm_rate_ctl_add_ref as *const () as usize,
            lpcm_rate_ctl_release as *const () as usize,
            crate::bridge_entry!(lpcm_rate_set_rate) as usize,
            lpcm_rate_get_rate as *const () as usize,
        ]
    })
}

// ============================================================================
// `IMFMediaStream` (10-slot vtable)
// ============================================================================

unsafe extern "win64" fn lpcm_stream_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_STREAMS.query_interface(
        this,
        riid,
        ppv,
        &[IID_IMFMediaEventGenerator, IID_IMFMediaStream],
        writable_guest,
    )
}

unsafe extern "win64" fn lpcm_stream_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_STREAMS.add_ref(this)
}

unsafe extern "win64" fn lpcm_stream_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_STREAMS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_stream_get_event(
    this: *mut c_void,
    flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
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
        pp_event.write_unaligned(null_mut());
        return MF_E_SHUTDOWN;
    }
    let mut ev_raw: *mut c_void = null_mut();
    let hr = com_call_slot(
        handle.source.stream_events.as_ptr(),
        3,
        flags as u64,
        (&mut ev_raw as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        let _ = write_checked(pp_event, null_mut());
        return hr;
    }
    if write_checked(pp_event, ev_raw).is_err() {
        drop(ComPtr::from_raw(ev_raw));
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn lpcm_stream_begin_get_event(
    this: *mut c_void,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if callback.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = validate_async_callback(callback) {
        return hr;
    }
    if let Err(hr) = validate_optional_unknown(state) {
        return hr;
    }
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
    com_call_slot(
        handle.source.stream_events.as_ptr(),
        4,
        callback as u64,
        state as u64,
        0,
    )
}

unsafe extern "win64" fn lpcm_stream_end_get_event(
    this: *mut c_void,
    result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_event) {
        return E_POINTER;
    }
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    if result.is_null() {
        pp_event.write_unaligned(null_mut());
        return E_POINTER;
    }
    if handle
        .source
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .phase
        == SourcePhase::Shutdown
    {
        pp_event.write_unaligned(null_mut());
        return MF_E_SHUTDOWN;
    }
    let mut ev_raw: *mut c_void = null_mut();
    let hr = com_call_slot(
        handle.source.stream_events.as_ptr(),
        5,
        result as u64,
        (&mut ev_raw as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 {
        let _ = write_checked(pp_event, null_mut());
        return hr;
    }
    if write_checked(pp_event, ev_raw).is_err() {
        drop(ComPtr::from_raw(ev_raw));
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn lpcm_stream_queue_event(
    this: *mut c_void,
    met: u32,
    ext: *const Guid,
    status: HRESULT,
    value: *const u8,
) -> HRESULT {
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let ext_guid = if ext.is_null() {
        Guid::ZERO
    } else {
        match read_guest_guid(ext) {
            Ok(g) => g,
            Err(hr) => return hr,
        }
    };
    let value_copy = if value.is_null() {
        None
    } else {
        if inaccessible(value as usize, PROPVARIANT_SIZE, false).is_some() {
            return E_POINTER;
        }
        let mut buf = [0u8; PROPVARIANT_SIZE];
        std::ptr::copy_nonoverlapping(value, buf.as_mut_ptr(), PROPVARIANT_SIZE);
        Some(buf)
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
    queue_event_var(
        &handle.source.stream_events,
        met,
        &ext_guid,
        status,
        value_copy.as_ref().map_or(null(), |b| b.as_ptr()),
    )
}

unsafe extern "win64" fn lpcm_stream_get_media_source(
    this: *mut c_void,
    pp_source: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_source) {
        return E_POINTER;
    }
    pp_source.write_unaligned(null_mut());
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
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
    let ptr = match LIVE_LPCM_SOURCES.add_ref_for_slot(handle.source_base, SOURCE_IFACE_SOURCE) {
        Ok(p) => p,
        Err(_) => return MF_E_SHUTDOWN,
    };
    if write_checked(pp_source, ptr).is_err() {
        let (_, dropped) = LIVE_LPCM_SOURCES.release_base(handle.source_base);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn lpcm_stream_get_stream_descriptor(
    this: *mut c_void,
    pp_sd: *mut *mut c_void,
) -> HRESULT {
    if !writable_guest(pp_sd) {
        return E_POINTER;
    }
    pp_sd.write_unaligned(null_mut());
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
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
    let sd = handle.source.stream_descriptor.clone();
    let raw = sd.into_raw();
    if write_checked(pp_sd, raw).is_err() {
        drop(ComPtr::from_raw(raw));
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn lpcm_stream_request_sample(
    this: *mut c_void,
    p_token: *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_LPCM_STREAMS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(_operation) = InFlight::enter(&handle.source.cursor_busy) else {
        return MF_E_NOTACCEPTING;
    };
    let token_ref = if p_token.is_null() {
        None
    } else {
        match GuestComRef::retain_unknown(p_token) {
            Ok(t) => Some(t),
            Err(hr) => return hr,
        }
    };

    let source = &handle.source;
    let align = u64::from(source.format.block_align);
    let chunk_bytes = source.format.chunk_bytes;

    // Extract read parameters and retain caller byte stream before dropping the mutex.
    let (bs_ref, read_offset, read_len, reverse, discontinuity) = {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        match rt.phase {
            SourcePhase::Shutdown => return MF_E_SHUTDOWN,
            SourcePhase::Stopped => return MF_E_MEDIA_SOURCE_WRONGSTATE,
            SourcePhase::Paused => return MF_E_NOTACCEPTING,
            SourcePhase::Started => {}
        }
        if !rt.stream_selected {
            return MF_E_NOTACCEPTING;
        }
        let reverse = rt.rate < 0.0;
        let at_eof = if reverse {
            rt.cursor_byte <= source.data_start
        } else {
            source.data_end.is_some_and(|end| {
                rt.cursor_byte >= end || end.saturating_sub(rt.cursor_byte) < align
            })
        };
        if at_eof {
            if !rt.eos_sent {
                rt.eos_sent = true;
                drop(rt);
                drop(token_ref);
                let hr = queue_event_var(
                    &source.stream_events,
                    ME_END_OF_STREAM,
                    &Guid::ZERO,
                    S_OK,
                    null(),
                );
                if hr < 0 {
                    return hr;
                }
                return queue_event_var(
                    &source.events,
                    ME_END_OF_PRESENTATION,
                    &Guid::ZERO,
                    S_OK,
                    null(),
                );
            }
            return S_OK;
        }
        let Some(ref bs) = rt.stream else {
            return MF_E_SHUTDOWN;
        };
        let bs_arc = Arc::clone(bs);
        let (read_offset, read_len) = if reverse {
            let avail = rt.cursor_byte.saturating_sub(source.data_start);
            let want = (avail.min(chunk_bytes as u64) / align) * align;
            (rt.cursor_byte - want, want as usize)
        } else {
            let max_rem = source
                .data_end
                .map_or(chunk_bytes as u64, |end| end.saturating_sub(rt.cursor_byte));
            let want = (max_rem.min(chunk_bytes as u64) / align) * align;
            (rt.cursor_byte, want as usize)
        };
        let disc = rt.discontinuity;
        drop(rt);
        (bs_arc, read_offset, read_len, reverse, disc)
    };

    if read_len == 0 {
        let emit_eos = {
            let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if rt.phase == SourcePhase::Shutdown {
                return MF_E_SHUTDOWN;
            }
            let first = !rt.eos_sent;
            rt.eos_sent = true;
            first
        };
        drop(token_ref);
        if emit_eos {
            let hr = queue_event_var(
                &source.stream_events,
                ME_END_OF_STREAM,
                &Guid::ZERO,
                S_OK,
                null(),
            );
            if hr < 0 {
                return hr;
            }
            return queue_event_var(
                &source.events,
                ME_END_OF_PRESENTATION,
                &Guid::ZERO,
                S_OK,
                null(),
            );
        }
        return S_OK;
    }

    if source.is_seekable {
        if let Err(hr) = bs_set_position(bs_ref.as_ptr(), read_offset) {
            return hr;
        }
    }
    let mut raw = vec![0u8; read_len];
    let mut total_read = 0usize;
    while total_read < read_len {
        let got = match bs_read_chunk(bs_ref.as_ptr(), &mut raw[total_read..]) {
            Ok(n) => n,
            Err(hr) => return hr,
        };
        if got == 0 {
            break;
        }
        total_read += got;
    }
    drop(bs_ref);

    let aligned_read = (total_read / usize::from(source.format.block_align))
        * usize::from(source.format.block_align);
    if aligned_read == 0 {
        let emit_eos = {
            let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if rt.phase == SourcePhase::Shutdown {
                return MF_E_SHUTDOWN;
            }
            let first = !rt.eos_sent;
            rt.eos_sent = true;
            first
        };
        drop(token_ref);
        if emit_eos {
            let hr = queue_event_var(
                &source.stream_events,
                ME_END_OF_STREAM,
                &Guid::ZERO,
                S_OK,
                null(),
            );
            if hr < 0 {
                return hr;
            }
            return queue_event_var(
                &source.events,
                ME_END_OF_PRESENTATION,
                &Guid::ZERO,
                S_OK,
                null(),
            );
        }
        return S_OK;
    }
    raw.truncate(aligned_read);

    // Byte-swap 16-bit big-endian `audio/L16` samples into little-endian PCM
    // (and reverse frames when rate < 0.0), matching `mfnetcore.dll` `0x100b26a2..0x100b2772`.
    transform_l16_pcm_block(&mut raw, usize::from(source.format.block_align), reverse);

    let sample_time = bytes_to_hns(
        read_offset.saturating_sub(source.data_start),
        source.format.avg_bytes_per_sec,
    );
    let sample_duration = bytes_to_hns(aligned_read as u64, source.format.avg_bytes_per_sec);

    let sample = match (|| -> Result<ComPtr, HRESULT> {
        let len_u32 = u32::try_from(raw.len()).map_err(|_| E_OUTOFMEMORY)?;
        let buf = receive_com(|out| MFCreateMemoryBuffer(len_u32, out))?;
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
        std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, raw.len());
        check_hr(com_call_slot(buf.as_ptr(), 4, 0, 0, 0))?;
        check_hr(com_call_slot(buf.as_ptr(), 6, len_u32 as u64, 0, 0))?;

        let sample = receive_com(|out| MFCreateSample(out))?;
        check_hr(com_call_slot(
            sample.as_ptr(),
            42,
            buf.as_usize() as u64,
            0,
            0,
        ))?;
        check_hr(com_call_slot(sample.as_ptr(), 36, sample_time as u64, 0, 0))?;
        check_hr(com_call_slot(
            sample.as_ptr(),
            38,
            sample_duration as u64,
            0,
            0,
        ))?;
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
        Err(hr) => return hr,
    };
    drop(token_ref);

    // Advance stream cursor only if source is still running.
    {
        let mut rt = source.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if rt.phase == SourcePhase::Shutdown {
            return MF_E_SHUTDOWN;
        }
        if rt.phase != SourcePhase::Started {
            return MF_E_MEDIA_SOURCE_WRONGSTATE;
        }
        if reverse {
            rt.cursor_byte = read_offset;
        } else {
            rt.cursor_byte = read_offset.saturating_add(aligned_read as u64);
        }
        rt.discontinuity = false;
    }

    queue_event_unk(
        &source.stream_events,
        ME_MEDIA_SAMPLE,
        &Guid::ZERO,
        S_OK,
        sample.as_ptr(),
    )
}

fn lpcm_stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_stream_qi as *const () as usize,
            lpcm_stream_add_ref as *const () as usize,
            lpcm_stream_release as *const () as usize,
            lpcm_stream_get_event as *const () as usize,
            lpcm_stream_begin_get_event as *const () as usize,
            lpcm_stream_end_get_event as *const () as usize,
            lpcm_stream_queue_event as *const () as usize,
            lpcm_stream_get_media_source as *const () as usize,
            lpcm_stream_get_stream_descriptor as *const () as usize,
            lpcm_stream_request_sample as *const () as usize,
        ]
    })
}

// ============================================================================
// `CLPCMByteStreamPlugin` (`IMFByteStreamHandler`, 7-slot vtable)
// ============================================================================

struct LpcmPluginState {
    owner_id: u64,
}

struct LpcmCompletion {
    owner_id: u64,
    source: Mutex<Option<ComPtr>>,
}

impl Drop for LpcmCompletion {
    fn drop(&mut self) {
        if let Some(src) = self
            .source
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            unsafe {
                let _ = com_call_slot(src.as_ptr(), 12, 0, 0, 0);
            }
            drop(src);
        }
    }
}

unsafe extern "win64" fn lpcm_plugin_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_LPCM_PLUGINS.query_interface(this, riid, ppv, &[IID_IMFByteStreamHandler], writable_guest)
}

unsafe extern "win64" fn lpcm_plugin_add_ref(this: *mut c_void) -> u32 {
    LIVE_LPCM_PLUGINS.add_ref(this)
}

unsafe extern "win64" fn lpcm_plugin_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_LPCM_PLUGINS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn lpcm_plugin_begin_create_object(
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
    let Some(plugin) = LIVE_LPCM_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `mfnetcore.dll` `0x100b0b4b..0x100b0bd4`: null stream or callback -> `E_INVALIDARG`.
    if p_byte_stream.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    if (dw_flags & (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM))
        == (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM)
        || (dw_flags & (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE))
            == (MF_RESOLUTION_IGNORE_EXTENSION | MF_RESOLUTION_KEEP_ALIVE)
    {
        return MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS;
    }
    if (dw_flags & MF_RESOLUTION_BYTESTREAM) != 0 {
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
    // Query and validate caller's `IMFByteStream` and open the LPCM media source
    // synchronously (matching retail `CLPCMByteStreamPlugin::BeginCreateObject`
    // `0x100b0b96..0x100b0bb4`, which fails before invoking `pCallback` on bad input).
    let bs_ref = match GuestComRef::query_byte_stream(p_byte_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let source = match open_lpcm_media_source(bs_ref) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    // Re-validate callback/state after `open_lpcm_media_source` guest reentry.
    let completion = LpcmCompletion {
        owner_id: plugin.owner_id,
        source: Mutex::new(Some(source)),
    };
    if let Err(hr) = validate_async_callback(p_callback) {
        return hr;
    }
    let delivery = match CheckedDelivery::retain(p_callback, punk_state, permit) {
        Ok(c) => c,
        Err(hr) => return hr,
    };

    // Re-validate optional `*pp_cancel_cookie` after all guest reentry and zero it
    // (retail `0x100b0bb6..0x100b0bbd` writes NULL because LPCM resolution is synchronous).
    if !pp_cancel_cookie.is_null() && write_checked(pp_cancel_cookie, null_mut()).is_err() {
        return E_POINTER;
    }
    delivery.invoke(null_mut(), S_OK, completion)
}

unsafe extern "win64" fn lpcm_plugin_end_create_object(
    this: *mut c_void,
    p_result: *mut c_void,
    p_object_type: *mut u32,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    let Some(plugin) = LIVE_LPCM_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `mfnetcore.dll` `0x100b0c26..0x100b0c75`: null `pResult`/`pObjectType`/`ppObject` -> `E_INVALIDARG`.
    if p_object_type.is_null() || pp_object.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(p_object_type) || !writable_guest(pp_object) {
        return E_POINTER;
    }
    if spans_overlap(
        p_object_type as usize,
        size_of::<u32>(),
        pp_object as usize,
        size_of::<*mut c_void>(),
    ) || spans_overlap(p_result as usize, 64, p_object_type as usize, 4)
        || spans_overlap(p_result as usize, 64, pp_object as usize, 8)
    {
        return E_INVALIDARG;
    }
    if p_result.is_null() {
        p_object_type.write_unaligned(MF_OBJECT_INVALID);
        pp_object.write_unaligned(null_mut());
        return E_INVALIDARG;
    }
    p_object_type.write_unaligned(MF_OBJECT_INVALID);
    pp_object.write_unaligned(null_mut());

    let Some(pinned_result) = pin_native_result(p_result) else {
        return E_UNEXPECTED;
    };
    let status = com_call_slot(pinned_result.as_ptr(), 4, 0, 0, 0);
    if status < 0 {
        return status;
    }
    let Some(done) = async_extension(pinned_result.as_ptr())
        .and_then(OnceLock::get)
        .and_then(|value| value.downcast_ref::<LpcmCompletion>())
    else {
        return E_UNEXPECTED;
    };
    if done.owner_id != plugin.owner_id {
        return E_UNEXPECTED;
    }
    let Some(source) = done.source.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return E_UNEXPECTED;
    };
    if !writable_guest(p_object_type) || !writable_guest(pp_object) {
        let _ = com_call_slot(source.as_ptr(), 12, 0, 0, 0);
        drop(source);
        return E_POINTER;
    }
    p_object_type.write_unaligned(MF_OBJECT_MEDIASOURCE);
    pp_object.write_unaligned(source.into_raw());
    S_OK
}

unsafe extern "win64" fn lpcm_plugin_cancel_object_creation(
    this: *mut c_void,
    _p_cancel_cookie: *mut c_void,
) -> HRESULT {
    let Some(_) = LIVE_LPCM_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    // Retail `mfnetcore.dll` `0x1004e920`: unconditionally returns `E_NOTIMPL`.
    E_NOTIMPL
}

unsafe extern "win64" fn lpcm_plugin_get_max_bytes(
    this: *mut c_void,
    pqw_bytes: *mut u64,
) -> HRESULT {
    let Some(_) = LIVE_LPCM_PLUGINS.pin(this) else {
        return E_INVALIDARG;
    };
    if pqw_bytes.is_null() || !writable_guest(pqw_bytes) {
        return E_POINTER;
    }
    // Retail `mfnetcore.dll` `0x100b0c90..0x100b0d48`: LPCM resolves via MIME type -> `0` bytes.
    pqw_bytes.write_unaligned(0u64);
    S_OK
}

fn lpcm_plugin_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            lpcm_plugin_qi as *const () as usize,
            lpcm_plugin_add_ref as *const () as usize,
            lpcm_plugin_release as *const () as usize,
            lpcm_plugin_begin_create_object as *const () as usize,
            lpcm_plugin_end_create_object as *const () as usize,
            lpcm_plugin_cancel_object_creation as *const () as usize,
            lpcm_plugin_get_max_bytes as *const () as usize,
        ]
    })
}

// ============================================================================
// Public Export (`mf.dll`)
// ============================================================================

/// `STDAPI MFCreateLPCMByteStreamPlugin(REFIID riid, LPVOID *ppvHandler);`
pub unsafe extern "win64" fn MFCreateLPCMByteStreamPlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_INVALIDARG;
    }
    if !writable_guest(ppv_handler) {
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
    let state = Arc::new(LpcmPluginState {
        owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
    });
    let raw = match LIVE_LPCM_PLUGINS.alloc(lpcm_plugin_vtable(), state) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_checked(ppv_handler, raw).is_err() {
        drop(LIVE_LPCM_PLUGINS.revoke(raw));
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
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release};
    use crate::misc::mf::source_reader::MF_SOURCE_READER_FIRST_AUDIO_STREAM;
    use crate::misc::mf::tests::TestPlatform;
    use crate::misc::mferror::MF_E_ATTRIBUTENOTFOUND;
    use crate::misc::mfplat::format_helpers::MF_AUDIO_FORMAT_PCM;
    use crate::misc::mfplat::{
        IID_IMFAsyncCallback, MFCreateMFByteStreamOnStream, MF_EVENT_FLAG_NO_WAIT,
        MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    };
    use crate::misc::mfreadwrite::MFCreateSourceReaderFromMediaSource;
    use crate::misc::ole32::memory_stream;
    use std::sync::atomic::{AtomicU32, Ordering as AtomOrd};
    use std::sync::Condvar;
    use std::time::Duration;

    const MF_MEDIA_TYPE_AUDIO: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
    const MF_MT_AUDIO_NUM_CHANNELS: Guid = guid("37e48bf5-645e-4c5b-89de-ada9e29b696a");
    const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = guid("5faeeae7-0290-4c31-9e8a-c534f68d9dba");
    const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = guid("f2deb57f-40fa-4764-aa33-ed4f2d1ff669");
    const MF_MT_AUDIO_BLOCK_ALIGNMENT: Guid = guid("322de230-9eeb-43bd-ab7a-ff412251541d");
    const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid = guid("1aab75c8-cfef-451c-ab95-ac034b8e1731");

    #[repr(C)]
    struct TestCallback {
        vtbl: *const usize,
        refs: AtomicU32,
        done: Mutex<Option<ComPtr>>,
        cv: Condvar,
    }

    unsafe extern "win64" fn test_cb_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        if riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IMFAsyncCallback {
            test_cb_add_ref(this);
            *ppv = this;
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn test_cb_add_ref(this: *mut c_void) -> u32 {
        let cb = &*(this as *const TestCallback);
        cb.refs.fetch_add(1, AtomOrd::Relaxed) + 1
    }

    unsafe extern "win64" fn test_cb_release(this: *mut c_void) -> u32 {
        let cb = &*(this as *const TestCallback);
        let prev = cb.refs.fetch_sub(1, AtomOrd::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this as *mut TestCallback));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn test_cb_get_params(
        _this: *mut c_void,
        flags: *mut u32,
        queue: *mut u32,
    ) -> HRESULT {
        if !flags.is_null() {
            flags.write_unaligned(0);
        }
        if !queue.is_null() {
            queue.write_unaligned(0);
        }
        S_OK
    }

    unsafe extern "win64" fn test_cb_invoke(this: *mut c_void, result: *mut c_void) -> HRESULT {
        let cb = &*(this as *const TestCallback);
        if let Some(res) = ComPtr::retain(result) {
            let mut slot = cb.done.lock().unwrap();
            *slot = Some(res);
            cb.cv.notify_all();
        }
        S_OK
    }

    fn make_test_callback() -> *mut TestCallback {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                test_cb_qi as *const () as usize,
                test_cb_add_ref as *const () as usize,
                test_cb_release as *const () as usize,
                test_cb_get_params as *const () as usize,
                test_cb_invoke as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(TestCallback {
            vtbl,
            refs: AtomicU32::new(1),
            done: Mutex::new(None),
            cv: Condvar::new(),
        }))
    }

    unsafe fn wait_for_result(cb: *mut TestCallback) -> ComPtr {
        let guard = (*cb).done.lock().unwrap();
        let (mut guard, _) = (*cb)
            .cv
            .wait_timeout_while(guard, Duration::from_secs(5), |slot| slot.is_none())
            .unwrap();
        guard.take().expect("async callback did not fire")
    }

    unsafe fn make_l16_byte_stream(be_samples: &[i16], content_type: Option<&str>) -> ComPtr {
        let mut raw = Vec::with_capacity(be_samples.len() * 2);
        for &s in be_samples {
            raw.extend_from_slice(&s.to_be_bytes());
        }
        let istream = ComPtr::from_raw(memory_stream(&raw)).expect("memory_stream");
        let bs = receive_com(|out| MFCreateMFByteStreamOnStream(istream.as_ptr(), out))
            .expect("MFCreateMFByteStreamOnStream");
        if let Some(mime) = content_type {
            let mut attr_raw = null_mut();
            assert_eq!(
                com_call_qi(bs.as_ptr(), &IID_IMFAttributes, &mut attr_raw),
                S_OK
            );
            let attrs = ComPtr::from_raw(attr_raw).unwrap();
            let wide: Vec<u16> = mime.encode_utf16().chain([0]).collect();
            assert_eq!(
                com_call_slot(
                    attrs.as_ptr(),
                    25,
                    &MF_BYTESTREAM_CONTENT_TYPE as *const Guid as u64,
                    wide.as_ptr() as u64,
                    0,
                ),
                S_OK
            );
        }
        bs
    }

    #[test]
    fn parse_mime_matches_retail_bounds_and_defaults() {
        let def = parse_lpcm_mime("audio/L16").unwrap();
        assert_eq!(def.sample_rate, 44_100);
        assert_eq!(def.channels, 2);
        assert_eq!(def.block_align, 4);
        assert_eq!(def.avg_bytes_per_sec, 176_400);

        let custom = parse_lpcm_mime("AUDIO/l16; rate=16000; channels=1; extra=ignored").unwrap();
        assert_eq!(custom.sample_rate, 16_000);
        assert_eq!(custom.channels, 1);
        assert_eq!(custom.block_align, 2);
        assert_eq!(custom.avg_bytes_per_sec, 32_000);

        assert_eq!(parse_lpcm_mime("audio/wav"), Err(MF_E_ASF_INVALIDDATA));
        assert_eq!(
            parse_lpcm_mime("audio/L16;rate=7999"),
            Err(MF_E_ASF_INVALIDDATA)
        );
        assert_eq!(
            parse_lpcm_mime("audio/L16;rate=48001"),
            Err(MF_E_ASF_INVALIDDATA)
        );
        assert_eq!(
            parse_lpcm_mime("audio/L16;channels=0"),
            Err(MF_E_ASF_INVALIDDATA)
        );
        assert_eq!(
            parse_lpcm_mime("audio/L16;channels=11"),
            Err(MF_E_ASF_INVALIDDATA)
        );
        assert_eq!(parse_lpcm_mime("audio/L16;rate=1=2"), Err(E_INVALIDARG));
    }

    #[test]
    fn lpcm_plugin_resolves_local_stream_swaps_l16_and_supports_rate_and_reader() {
        let _platform = TestPlatform::start();
        unsafe {
            // 1. Factory negative guards & QI.
            let mut out: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(
                MFCreateLPCMByteStreamPlugin(&IID_IMFByteStreamHandler, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(MFCreateLPCMByteStreamPlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(
                MFCreateLPCMByteStreamPlugin(&MF_PD_DURATION, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            let mut handler_raw = null_mut();
            assert_eq!(
                MFCreateLPCMByteStreamPlugin(&IID_IMFByteStreamHandler, &mut handler_raw),
                S_OK
            );
            let handler = ComPtr::from_raw(handler_raw).unwrap();

            // GetMaxNumberOfBytesRequiredForResolution -> 0; CancelObjectCreation -> E_NOTIMPL.
            let mut max_bytes = 999u64;
            assert_eq!(com_call_slot(handler.as_ptr(), 6, 0, 0, 0), E_POINTER);
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    6,
                    (&mut max_bytes as *mut u64) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(max_bytes, 0);
            assert_eq!(com_call_slot(handler.as_ptr(), 5, 0, 0, 0), E_NOTIMPL);

            // 2. Build 16 kHz mono L16 local byte stream (800 samples = 50 ms) with known pattern.
            let expected: Vec<i16> = (0..800i16)
                .map(|i| i.wrapping_mul(37).wrapping_sub(12000))
                .collect();
            let bs = make_l16_byte_stream(&expected, Some("audio/L16;rate=16000;channels=1"));

            // Negative URL hint & flag guards.
            let cb = make_test_callback();
            let bad_url: Vec<u16> = "http://example.invalid/live.l16\0".encode_utf16().collect();
            let args_bad_url = [
                bs.as_usize() as u64,
                bad_url.as_ptr() as u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args_bad_url).unwrap() as HRESULT,
                MF_E_UNSUPPORTED_SCHEME
            );
            let args_mutex_flags = [
                bs.as_usize() as u64,
                0,
                (MF_RESOLUTION_MEDIASOURCE | MF_RESOLUTION_BYTESTREAM) as u64,
                0,
                0,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args_mutex_flags).unwrap() as HRESULT,
                MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS
            );

            // Missing content type and bad MIME fail synchronously before callback.
            let bs_no_mime = make_l16_byte_stream(&expected, None);
            let args_no_mime = [
                bs_no_mime.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args_no_mime).unwrap() as HRESULT,
                MF_E_ATTRIBUTENOTFOUND
            );
            let bs_bad_mime = make_l16_byte_stream(&expected, Some("audio/L16;rate=96000"));
            let args_bad_mime = [
                bs_bad_mime.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args_bad_mime).unwrap() as HRESULT,
                MF_E_ASF_INVALIDDATA
            );

            // 3. Resolve valid local LPCM byte stream.
            let mut cookie: *mut c_void = 0x5555 as *mut c_void;
            let local_url: Vec<u16> = "C:\\local\\tone.l16\0".encode_utf16().collect();
            let args_ok = [
                bs.as_usize() as u64,
                local_url.as_ptr() as u64,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                (&mut cookie as *mut *mut c_void) as u64,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args_ok).unwrap() as HRESULT,
                S_OK
            );
            assert!(cookie.is_null());

            let async_res = wait_for_result(cb);
            // Replaying the private callback must not deliver a second result.
            let proxy = async_res.as_ptr().cast::<u8>().add(0x28)
                .cast::<*mut c_void>().read_unaligned();
            assert!(!proxy.is_null());
            assert_eq!(com_call_slot(proxy, 4, async_res.as_usize() as u64, 0, 0), E_UNEXPECTED);
            let mut obj_type = MF_OBJECT_INVALID;
            let mut src_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    async_res.as_usize() as u64,
                    (&mut obj_type as *mut u32) as u64,
                    (&mut src_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(obj_type, MF_OBJECT_MEDIASOURCE);
            // Second EndCreateObject on same result returns E_UNEXPECTED.
            let mut dup_obj = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    async_res.as_usize() as u64,
                    (&mut obj_type as *mut u32) as u64,
                    (&mut dup_obj as *mut *mut c_void) as u64,
                ),
                E_UNEXPECTED
            );

            let src_unk = ComPtr::from_raw(src_raw).unwrap();
            let mut src_ms_raw = null_mut();
            assert_eq!(
                com_call_qi(src_unk.as_ptr(), &IID_IMFMediaSource, &mut src_ms_raw),
                S_OK
            );
            let src = ComPtr::from_raw(src_ms_raw).unwrap();

            // Verify PD attributes & media type.
            let pd = receive_com(|out| com_call_slot(src.as_ptr(), 8, out as u64, 0, 0)).unwrap();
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
            assert_eq!(dur, 500_000); // 50 ms in 100ns ticks
            let mut file_size = 0u64;
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    8,
                    &MF_PD_TOTAL_FILE_SIZE as *const Guid as u64,
                    (&mut file_size as *mut u64) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(file_size, 1600);
            let mut bitrate = 0u32;
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    7,
                    &MF_PD_AUDIO_ENCODING_BITRATE as *const Guid as u64,
                    (&mut bitrate as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(bitrate, 16_000 * 2 * 8);

            let mut selected = 0i32;
            let mut sd_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    pd.as_ptr(),
                    34,
                    0,
                    (&mut selected as *mut i32) as u64,
                    (&mut sd_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_ne!(selected, 0);
            let sd = ComPtr::from_raw(sd_raw).unwrap();
            let mth = receive_com(|out| com_call_slot(sd.as_ptr(), 34, out as u64, 0, 0)).unwrap();
            let mt = receive_com(|out| com_call_slot(mth.as_ptr(), 7, out as u64, 0, 0)).unwrap();
            let mut major = Guid::ZERO;
            let mut subtype = Guid::ZERO;
            let mut sr = 0u32;
            let mut ch = 0u32;
            let mut bps = 0u32;
            let mut ba = 0u32;
            let mut abps = 0u32;
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    10,
                    &MF_MT_MAJOR_TYPE as *const Guid as u64,
                    (&mut major as *mut Guid) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    10,
                    &MF_MT_SUBTYPE as *const Guid as u64,
                    (&mut subtype as *mut Guid) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    7,
                    &MF_MT_AUDIO_SAMPLES_PER_SECOND as *const Guid as u64,
                    (&mut sr as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    7,
                    &MF_MT_AUDIO_NUM_CHANNELS as *const Guid as u64,
                    (&mut ch as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    7,
                    &MF_MT_AUDIO_BITS_PER_SAMPLE as *const Guid as u64,
                    (&mut bps as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    7,
                    &MF_MT_AUDIO_BLOCK_ALIGNMENT as *const Guid as u64,
                    (&mut ba as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt.as_ptr(),
                    7,
                    &MF_MT_AUDIO_AVG_BYTES_PER_SECOND as *const Guid as u64,
                    (&mut abps as *mut u32) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(major, MF_MEDIA_TYPE_AUDIO);
            assert_eq!(subtype, MF_AUDIO_FORMAT_PCM);
            assert_eq!((sr, ch, bps, ba, abps), (16_000, 1, 16, 2, 32_000));

            // 4. Verify `IMFGetService` (`MF_RATE_CONTROL_SERVICE`) -> `IMFRateSupport` / `IMFRateControl` + Win64 XMM bridge.
            let mut gs_raw = null_mut();
            assert_eq!(
                com_call_qi(src.as_ptr(), &IID_IMFGetService, &mut gs_raw),
                S_OK
            );
            let gs = ComPtr::from_raw(gs_raw).unwrap();
            let mut rs_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    gs.as_ptr(),
                    3,
                    &MF_RATE_CONTROL_SERVICE as *const Guid as u64,
                    &IID_IMF_RATE_SUPPORT as *const Guid as u64,
                    (&mut rs_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let rs = ComPtr::from_raw(rs_raw).unwrap();
            let mut fastest = 0.0f32;
            assert_eq!(
                com_call_slot(
                    rs.as_ptr(),
                    4,
                    MFRATE_FORWARD as u64,
                    0,
                    (&mut fastest as *mut f32) as u64
                ),
                S_OK
            );
            assert_eq!(fastest, LPCM_MAX_ABS_RATE);
            let mut nearest = 0.0f32;
            assert_eq!(
                lpcm_rate_is_supported(rs.as_ptr(), 0, 2.0f32, &mut nearest),
                S_OK
            );
            assert_eq!(nearest, 2.0f32);
            assert_eq!(
                lpcm_rate_is_supported(rs.as_ptr(), 0, 2_000_000.0f32, &mut nearest),
                MF_E_UNSUPPORTED_RATE
            );
            assert_eq!(nearest, LPCM_MAX_ABS_RATE);

            let mut rc_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    gs.as_ptr(),
                    3,
                    &MF_RATE_CONTROL_SERVICE as *const Guid as u64,
                    &IID_IMF_RATE_CONTROL as *const Guid as u64,
                    (&mut rc_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let rc = ComPtr::from_raw(rc_raw).unwrap();
            assert_eq!(lpcm_rate_set_rate(rc.as_ptr(), 0, 1.5f32), S_OK);
            let mut got_thin = 99i32;
            let mut got_rate = 0.0f32;
            assert_eq!(
                com_call_slot(
                    rc.as_ptr(),
                    4,
                    (&mut got_thin as *mut BOOL) as u64,
                    (&mut got_rate as *mut f32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!((got_thin, got_rate), (0, 1.5f32));
            assert_eq!(lpcm_rate_set_rate(rc.as_ptr(), 0, 1.0f32), S_OK);

            // 5. Read decoded little-endian PCM via `IMFSourceReader` and verify exact byte-swapped samples!
            let reader = receive_com(|out| {
                MFCreateSourceReaderFromMediaSource(src.as_ptr(), null_mut(), out)
            })
            .expect("MFCreateSourceReaderFromMediaSource");
            let mut decoded: Vec<i16> = Vec::new();
            loop {
                let mut actual_idx = 0u32;
                let mut stream_flags = 0u32;
                let mut ts = 0i64;
                let mut sample_raw: *mut c_void = null_mut();
                let args = [
                    MF_SOURCE_READER_FIRST_AUDIO_STREAM as u64,
                    0u64,
                    (&mut actual_idx as *mut u32) as u64,
                    (&mut stream_flags as *mut u32) as u64,
                    (&mut ts as *mut i64) as u64,
                    (&mut sample_raw as *mut *mut c_void) as u64,
                ];
                assert_eq!(
                    com_call_slot_raw(reader.as_ptr(), 9, &args).unwrap() as HRESULT,
                    S_OK
                );
                if !sample_raw.is_null() {
                    let sample = ComPtr::from_raw(sample_raw).unwrap();
                    let buf =
                        receive_com(|out| com_call_slot(sample.as_ptr(), 40, 0, out as u64, 0))
                            .unwrap();
                    let mut data: *mut u8 = null_mut();
                    let mut cur_len = 0u32;
                    assert_eq!(
                        com_call_slot(
                            buf.as_ptr(),
                            3,
                            (&mut data as *mut *mut u8) as u64,
                            0,
                            (&mut cur_len as *mut u32) as u64,
                        ),
                        S_OK
                    );
                    let slice = std::slice::from_raw_parts(data, cur_len as usize);
                    for pair in slice.chunks_exact(2) {
                        decoded.push(i16::from_le_bytes([pair[0], pair[1]]));
                    }
                    assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);
                }
                if (stream_flags & 2) != 0 {
                    // MF_SOURCE_READERF_ENDOFSTREAM
                    break;
                }
            }
            assert_eq!(decoded, expected);

            // Direct event / shutdown checks.
            drop(reader);
            assert_eq!(com_call_slot(src.as_ptr(), 12, 0, 0, 0), MF_E_SHUTDOWN);

            // Verify second independent resolve + direct IMFMediaStream::RequestSample + Pause/Stop/Shutdown.
            let cb2_raw = make_test_callback();
            let bs2 = make_l16_byte_stream(
                &[0x1234i16, -0x2345i16, 0x00FFi16, -1i16],
                Some("audio/L16"),
            );
            let args2 = [
                bs2.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb2_raw as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args2).unwrap() as HRESULT,
                S_OK
            );
            let res2 = wait_for_result(cb2_raw);
            let mut ot2 = MF_OBJECT_INVALID;
            let mut src2_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res2.as_usize() as u64,
                    (&mut ot2 as *mut u32) as u64,
                    (&mut src2_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let src2 = ComPtr::from_raw(src2_raw).unwrap();
            let pd2 = receive_com(|out| com_call_slot(src2.as_ptr(), 8, out as u64, 0, 0)).unwrap();
            let start_empty = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(
                    src2.as_ptr(),
                    9,
                    pd2.as_usize() as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    start_empty.as_ptr() as u64,
                ),
                S_OK
            );
            // Pop ME_NEW_STREAM and verify event.
            let ev = receive_com(|out| {
                com_call_slot(
                    src2.as_ptr(),
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    out as u64,
                    0,
                )
            })
            .unwrap();
            let mut met = 0u32;
            assert_eq!(
                com_call_slot(ev.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(met, ME_NEW_STREAM);
            assert_eq!(com_call_slot(src2.as_ptr(), 11, 0, 0, 0), S_OK); // Pause
            assert_eq!(com_call_slot(src2.as_ptr(), 10, 0, 0, 0), S_OK); // Stop
            assert_eq!(
                com_call_slot(src2.as_ptr(), 11, 0, 0, 0),
                MF_E_INVALID_STATE_TRANSITION
            );
            assert_eq!(com_call_slot(src2.as_ptr(), 12, 0, 0, 0), S_OK); // Shutdown
            assert_eq!(com_call_slot(src2.as_ptr(), 12, 0, 0, 0), MF_E_SHUTDOWN);

            // Cleanup callbacks.
            com_call_add_ref(cb as *mut c_void);
            com_call_release(cb as *mut c_void);
            com_call_release(cb as *mut c_void);
            com_call_release(cb2_raw as *mut c_void);
        }
    }

    #[test]
    fn lpcm_reverse_rate_and_unaligned_outputs() {
        let _platform = TestPlatform::start();
        unsafe {
            // Unaligned factory out-pointer (offset +1 in stack buffer).
            let mut unaligned_buf = [0u8; 32];
            let unaligned_ppv = unaligned_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateLPCMByteStreamPlugin(&IID_IMFByteStreamHandler, unaligned_ppv),
                S_OK
            );
            let handler = ComPtr::from_raw(unaligned_ppv.read_unaligned()).unwrap();

            let mut max_buf = [0xAAu8; 16];
            let unaligned_max = max_buf.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(
                com_call_slot(handler.as_ptr(), 6, unaligned_max as u64, 0, 0),
                S_OK
            );
            assert_eq!(unaligned_max.read_unaligned(), 0);

            // Stereo 8 kHz stream (2 frames = 8 bytes): frame0=(100, -200), frame1=(300, -400).
            let frames = [100i16, -200i16, 300i16, -400i16];
            let bs = make_l16_byte_stream(&frames, Some("audio/L16;rate=8000;channels=2"));
            let cb = make_test_callback();
            let args = [
                bs.as_usize() as u64,
                0,
                MF_RESOLUTION_MEDIASOURCE as u64,
                0,
                0,
                cb as u64,
                0,
            ];
            assert_eq!(
                com_call_slot_raw(handler.as_ptr(), 3, &args).unwrap() as HRESULT,
                S_OK
            );
            let res = wait_for_result(cb);
            let mut ot = MF_OBJECT_INVALID;
            let mut src_raw = null_mut();
            assert_eq!(
                com_call_slot(
                    handler.as_ptr(),
                    4,
                    res.as_usize() as u64,
                    (&mut ot as *mut u32) as u64,
                    (&mut src_raw as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let src = ComPtr::from_raw(src_raw).unwrap();

            // Set reverse rate -1.0 via IMFRateControl and verify Win64 XMM bridge on slot 3.
            let mut rc_raw = null_mut();
            assert_eq!(
                com_call_qi(src.as_ptr(), &IID_IMF_RATE_CONTROL, &mut rc_raw),
                S_OK
            );
            let rc = ComPtr::from_raw(rc_raw).unwrap();
            let rc_vtbl = std::ptr::read_unaligned(rc.as_ptr() as *const *const usize);
            let set_rate_slot = std::ptr::read_unaligned(rc_vtbl.add(3));
            assert_eq!(
                set_rate_slot,
                crate::bridge_entry!(lpcm_rate_set_rate) as usize
            );
            let (hr_xmm, _) = crate::call_guest8_xmm(
                set_rate_slot,
                rc.as_usize() as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                [0, 0, (-1.0f32).to_bits() as u128, 0],
            );
            assert_eq!(hr_xmm as HRESULT, S_OK);

            // Start at end of stream (2 frames at 8000 Hz = 2500 ticks) and request sample -> reversed frames!
            let pd = receive_com(|out| com_call_slot(src.as_ptr(), 8, out as u64, 0, 0)).unwrap();
            let start_end = time_variant_i8(2_500);
            assert_eq!(
                com_call_slot(
                    src.as_ptr(),
                    9,
                    pd.as_usize() as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    start_end.as_ptr() as u64,
                ),
                S_OK
            );
            // Pop ME_NEW_STREAM and extract IMFMediaStream.
            let ev_ns = receive_com(|out| {
                com_call_slot(src.as_ptr(), 3, MF_EVENT_FLAG_NO_WAIT as u64, out as u64, 0)
            })
            .unwrap();
            let mut pv_stream = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(ev_ns.as_ptr(), 36, pv_stream.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            let stream_ptr =
                usize::from_le_bytes(pv_stream[8..16].try_into().unwrap()) as *mut c_void;
            assert!(!stream_ptr.is_null());
            let stream = ComPtr::from_raw(stream_ptr).unwrap();

            // Drain ME_STREAM_STARTED, request reverse sample, verify frame1 precedes frame0.
            let _ev_st = receive_com(|out| {
                com_call_slot(
                    stream.as_ptr(),
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    out as u64,
                    0,
                )
            })
            .unwrap();
            assert_eq!(com_call_slot(stream.as_ptr(), 9, 0, 0, 0), S_OK);
            let ev_s = receive_com(|out| {
                com_call_slot(
                    stream.as_ptr(),
                    3,
                    MF_EVENT_FLAG_NO_WAIT as u64,
                    out as u64,
                    0,
                )
            })
            .unwrap();
            let mut met = 0u32;
            assert_eq!(
                com_call_slot(ev_s.as_ptr(), 33, (&mut met as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(met, ME_MEDIA_SAMPLE);
            let mut pv_s = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                com_call_slot(ev_s.as_ptr(), 36, pv_s.as_mut_ptr() as u64, 0, 0),
                S_OK
            );
            let sample_ptr = usize::from_le_bytes(pv_s[8..16].try_into().unwrap()) as *mut c_void;
            let sample = ComPtr::from_raw(sample_ptr).unwrap();
            let buf =
                receive_com(|out| com_call_slot(sample.as_ptr(), 40, 0, out as u64, 0)).unwrap();
            let mut data: *mut u8 = null_mut();
            let mut cur_len = 0u32;
            assert_eq!(
                com_call_slot(
                    buf.as_ptr(),
                    3,
                    (&mut data as *mut *mut u8) as u64,
                    0,
                    (&mut cur_len as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(cur_len, 8);
            let got: Vec<i16> = std::slice::from_raw_parts(data, 8)
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            assert_eq!(got, vec![300i16, -400i16, 100i16, -200i16]);
            assert_eq!(com_call_slot(buf.as_ptr(), 4, 0, 0, 0), S_OK);

            assert_eq!(com_call_slot(src.as_ptr(), 12, 0, 0, 0), S_OK);
            com_call_release(cb as *mut c_void);
        }
    }
}
