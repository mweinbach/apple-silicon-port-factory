//! Verified ordinal-only `windows.storage.dll` date grouping description export
//! replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `#910` (`CreateDateGroupDescription`, Wine 12 `windows.storage.spec` line 63:
//!   `910 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll`
//!   `10.0.26100.863`, SHA-256
//!   `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, RVA `0x570df0` tail-jumping to
//!   `CDateGroupingDescription::s_CreateInstance` at `0x1805703c8..0x180570469`;
//!   matching public `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`,
//!   public symbol
//!   `?s_CreateInstance@CDateGroupingDescription@@SAJW4DATE_TIME_UNIT@@AEBU_FILETIME@@1AEBU_GUID@@PEAPEAX@Z`).
//!
//! # Historical ordinal stability (verified offline against retail x64 DLL + PDB pairs)
//! - `10.0.10240.17976` (Win10 1507): `#910` = `CreateDateGroupDescription` (RVA `0x258f40`, ordinal-only, 5-arg ABI)
//! - `10.0.14393.3085` (Win10 1607): `#910` = `CreateDateGroupDescription` (RVA `0x45c9b0`, ordinal-only)
//! - `10.0.17763.1007` (Win10 1809): `#910` = `CreateDateGroupDescription` (RVA `0x483660`, ordinal-only)
//! - `10.0.19041.329` (Win10 2004/22H2): `#910` = `CreateDateGroupDescription` (RVA `0x4b0c30`, ordinal-only)
//! - `10.0.22000.282` (Win11 21H2): `#910` = `CreateDateGroupDescription` (RVA `0x55f4b0`, ordinal-only)
//! - `10.0.22621.317` (Win11 22H2): `#910` = `CreateDateGroupDescription` (RVA `0x571450`, ordinal-only)
//! - `10.0.26100.863` (Win11 24H2): `#910` = `CreateDateGroupDescription` (RVA `0x570df0`, ordinal-only)
//! - `shell32.dll` `#910` is also `CreateDateGroupDescription` (`10.0.10240.18608`
//!   RVA `0x225cc0` local `CDateGroupingDescription::s_CreateInstance`; `10.0.26100.863`
//!   RVA `0x214140` delay-load thunk to `Windows.Storage.dll!#910`). Zero ordinal
//!   conflicts exist across Windows 10/11.
//!
//! # Verified retail Win64 ABI and COM layout
//! - `#910`:
//!   `HRESULT WINAPI CreateDateGroupDescription(DATE_TIME_UNIT unit, const FILETIME *pftStart, const FILETIME *pftEnd, REFIID riid, void **ppv)`
//!   - `ecx` (`unit`): 32-bit `DATE_TIME_UNIT` stored verbatim without range rejection
//!     (upper 32 bits of `rcx` ignored; `0x1805703e8: mov r15d, ecx`).
//!   - `rdx` (`pftStart`), `r8` (`pftEnd`): required `const FILETIME&` pointers read as
//!     8-byte little-endian timestamps (`0x18056cfa3`, `0x18056cfaa`).
//!   - `r9` (`riid`), `[rsp+0x28]` (`ppv`): zeroes `*ppv` at entry (`0x180570402`),
//!     instantiates `CDateGroupingDescription`, queries `riid`, and releases the
//!     temporary creation reference (`0x180570439..0x18057044a`).
//! - `CDateGroupingDescription` `QITAB` (`0x1806925e0`):
//!   - Offset `0`: `IID_IDateGroupingDescription` (`67ba1597-eda6-4554-96a0-2e5a008916f7`,
//!     `0x1806b7410`) and `IID_IUnknown`.
//!   - Offset `+8`: `IID_IPersistStream` (`00000109-0000-0000-c000-000000000046`,
//!     `0x1806b1590`) and `IID_IPersist` (`0000010c-0000-0000-c000-000000000046`,
//!     `0x1806bf480`).
//! - `IDateGroupingDescription` vtable (`0x18068ae60`, 5 slots):
//!   - `0..2`: `IUnknown` (`QueryInterface`, `AddRef`, `Release`).
//!   - `3`: `GetDateUnitAndInterval(DATE_TIME_UNIT *pUnit, FILETIME *pftStart, FILETIME *pftEnd)`
//!     (`0x18056dea0`).
//!   - `4`: `SetDateUnitAndInterval(DATE_TIME_UNIT unit, const FILETIME *pftStart, const FILETIME *pftEnd)`
//!     (`0x18056fe30`: `pftStart` and `pftEnd` are independently optional; NULL leaves
//!     the corresponding stored `FILETIME` unchanged).
//! - `IPersistStream` vtable (`0x18068ae20`, 8 slots):
//!   - `0..2`: `IUnknown` thunks adjusting `this` by `-8`.
//!   - `3`: `GetClassID` (`0x180339440`: returns `E_NOTIMPL`).
//!   - `4`: `IsDirty` (`0x180339440`: returns `E_NOTIMPL`).
//!   - `5`: `Load(IStream *pstm)` (`0x18056e3b0`: 3 exact `IStream::Read` calls of
//!     4, 8, and 8 bytes for `unit`, `ftStart`, and `ftEnd`).
//!   - `6`: `Save(IStream *pstm, BOOL fClearDirty)` (`0x18056fdb0`: 3 exact
//!     `IStream::Write` calls of 4, 8, and 8 bytes; `fClearDirty` ignored).
//!   - `7`: `GetSizeMax` (`0x180339440`: returns `E_NOTIMPL`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, write_null_out, Guid, IID_IPersist, IID_IUnknown};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::shell32::accessible;
use crate::types::{
    BOOL, E_FAIL, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FILETIME, HRESULT, LPVOID, S_OK,
};
use std::ffi::c_void;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// `IID_IDateGroupingDescription` (`windows.storage.dll` `0x1806b7410`).
const IID_IDATE_GROUPING_DESCRIPTION: Guid = guid("67ba1597-eda6-4554-96a0-2e5a008916f7");
/// `IID_IPersistStream` (`windows.storage.dll` `0x1806b1590`).
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");

const ISTREAM_SLOT_READ: usize = 3;
const ISTREAM_SLOT_WRITE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DateGroupingState {
    unit: u32,
    ft_start: u64,
    ft_end: u64,
}

static DATES: LazyLock<PrivateComTable<Mutex<DateGroupingState>, 2>> =
    LazyLock::new(|| PrivateComTable::new(4096));

pub(super) fn valid_out<T>(out: *mut T) -> bool {
    accessible(out, 1, true) && !DATES.overlaps_any(out as usize, std::mem::size_of::<T>())
}

fn overlaps<T, U>(a: *const T, b: *const U) -> bool {
    (a as usize) < (b as usize).saturating_add(std::mem::size_of::<U>())
        && (b as usize) < (a as usize).saturating_add(std::mem::size_of::<T>())
}

static DATE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static PERSIST_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

#[inline]
const fn filetime_to_u64(ft: FILETIME) -> u64 {
    (ft.dwLowDateTime as u64) | ((ft.dwHighDateTime as u64) << 32)
}

unsafe fn prepare_out_ptr(out: *mut LPVOID) -> Result<(), HRESULT> {
    if out.is_null() || !valid_out(out) {
        return Err(E_POINTER);
    }
    write_null_out(out);
    Ok(())
}

unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_filetime_checked(ptr: *const FILETIME) -> Result<u64, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(filetime_to_u64(ptr.read_unaligned()))
}

fn date_vtable() -> *const usize {
    register_vtable_once(&DATE_VTBL, || {
        [
            date_qi as *const () as usize,
            date_add_ref as *const () as usize,
            date_release as *const () as usize,
            date_get_unit_and_interval as *const () as usize,
            date_set_unit_and_interval as *const () as usize,
        ]
    })
}

fn persist_vtable() -> *const usize {
    register_vtable_once(&PERSIST_VTBL, || {
        [
            persist_qi as *const () as usize,
            persist_add_ref as *const () as usize,
            persist_release as *const () as usize,
            persist_get_class_id as *const () as usize,
            persist_is_dirty as *const () as usize,
            persist_load as *const () as usize,
            persist_save as *const () as usize,
            persist_get_size_max as *const () as usize,
        ]
    })
}

unsafe fn obj_from_date(this: LPVOID) -> Option<LPVOID> {
    DATES.pin(this).map(|_| this)
}

unsafe fn obj_from_persist(this: LPVOID) -> Option<LPVOID> {
    obj_from_date((this as usize).checked_sub(8)? as LPVOID)
}

unsafe fn qi_obj(obj: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    let requested = read_guid_checked(riid);
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let iid = match requested {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iface = if iid == IID_IUnknown || iid == IID_IDATE_GROUPING_DESCRIPTION {
        obj.cast::<c_void>()
    } else if iid == IID_IPERSIST_STREAM || iid == IID_IPersist {
        obj.byte_add(8)
    } else {
        return E_NOINTERFACE;
    };
    if DATES.add_ref(obj) == 0 {
        return E_POINTER;
    }
    ppv.write_unaligned(iface);
    S_OK
}

/// Re-validates `pstm` and its `ISequentialStream::Read` (slot 3) or `Write`
/// (slot 4) target immediately before every transfer, then enforces exact byte
/// count completion matching `shcore!IStream_Read` / `IStream_Write`.
unsafe fn stream_transfer_exact(
    pstm: *mut c_void,
    slot: usize,
    buf: *const u8,
    len: usize,
) -> HRESULT {
    let target = match checked_com_method(pstm, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let mut done: u32 = 0;
    let want = len as u32;
    let hr = crate::call_guest8(
        target,
        pstm as u64,
        buf as u64,
        want as u64,
        (&mut done as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as u32 as HRESULT;
    if hr < 0 {
        hr
    } else if done != want {
        E_FAIL
    } else {
        hr
    }
}

// ---------------------------------------------------------------------------
// IDateGroupingDescription vtable methods (offset 0)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn date_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    let Some(obj) = obj_from_date(this) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(obj, riid, ppv)
}

unsafe extern "win64" fn date_add_ref(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_date(this) else {
        return 0;
    };
    DATES.add_ref(obj)
}

unsafe extern "win64" fn date_release(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_date(this) else {
        return 0;
    };
    DATES.release(obj).0
}

/// `IDateGroupingDescription::GetDateUnitAndInterval` (`0x18056dea0`).
unsafe extern "win64" fn date_get_unit_and_interval(
    this: *mut c_void,
    p_unit: *mut u32,
    pft_start: *mut FILETIME,
    pft_end: *mut FILETIME,
) -> HRESULT {
    let Some(obj) = DATES.pin(this) else {
        return E_POINTER;
    };
    if p_unit.is_null()
        || !valid_out(p_unit)
        || pft_start.is_null()
        || !valid_out(pft_start)
        || pft_end.is_null()
        || !valid_out(pft_end)
        || overlaps(p_unit, pft_start)
        || overlaps(p_unit, pft_end)
        || overlaps(pft_start, pft_end)
    {
        return E_POINTER;
    }
    let st = *obj.lock().unwrap_or_else(|e| e.into_inner());
    p_unit.write_unaligned(st.unit);
    pft_start.write_unaligned(FILETIME::from_u64(st.ft_start));
    pft_end.write_unaligned(FILETIME::from_u64(st.ft_end));
    S_OK
}

/// `IDateGroupingDescription::SetDateUnitAndInterval` (`0x18056fe30`).
unsafe extern "win64" fn date_set_unit_and_interval(
    this: *mut c_void,
    unit: u32,
    pft_start: *const FILETIME,
    pft_end: *const FILETIME,
) -> HRESULT {
    let Some(obj) = DATES.pin(this) else {
        return E_POINTER;
    };
    // Validate both optional input pointers before mutating any state.
    let next_start = if pft_start.is_null() {
        None
    } else {
        match read_filetime_checked(pft_start) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        }
    };
    let next_end = if pft_end.is_null() {
        None
    } else {
        match read_filetime_checked(pft_end) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        }
    };
    let mut st = obj.lock().unwrap_or_else(|e| e.into_inner());
    st.unit = unit;
    if let Some(v) = next_start {
        st.ft_start = v;
    }
    if let Some(v) = next_end {
        st.ft_end = v;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IPersist / IPersistStream vtable methods (offset +8)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn persist_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    let Some(obj) = obj_from_persist(this) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(obj, riid, ppv)
}

unsafe extern "win64" fn persist_add_ref(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_persist(this) else {
        return 0;
    };
    DATES.add_ref(obj)
}

unsafe extern "win64" fn persist_release(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_persist(this) else {
        return 0;
    };
    DATES.release(obj).0
}

/// `CDateGroupingDescription::GetClassID` (`0x180339440`: returns `E_NOTIMPL`).
unsafe extern "win64" fn persist_get_class_id(this: *mut c_void, _class_id: *mut Guid) -> HRESULT {
    if obj_from_persist(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

/// `CDateGroupingDescription::IsDirty` (`0x180339440`: returns `E_NOTIMPL`).
unsafe extern "win64" fn persist_is_dirty(this: *mut c_void) -> HRESULT {
    if obj_from_persist(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

/// `CDateGroupingDescription::Load` (`0x18056e3b0`): reads 4 + 8 + 8 bytes in
/// three validated `IStream::Read` calls and commits atomically on full success.
unsafe extern "win64" fn persist_load(this: *mut c_void, pstm: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_persist(this).and_then(|p| DATES.pin(p)) else {
        return E_POINTER;
    };

    let mut unit_bytes = [0u8; 4];
    let hr = stream_transfer_exact(pstm, ISTREAM_SLOT_READ, unit_bytes.as_mut_ptr(), 4);
    if hr < 0 {
        return hr;
    }

    let mut start_bytes = [0u8; 8];
    let hr = stream_transfer_exact(pstm, ISTREAM_SLOT_READ, start_bytes.as_mut_ptr(), 8);
    if hr < 0 {
        return hr;
    }

    let mut end_bytes = [0u8; 8];
    let hr = stream_transfer_exact(pstm, ISTREAM_SLOT_READ, end_bytes.as_mut_ptr(), 8);
    if hr < 0 {
        return hr;
    }

    let mut st = obj.lock().unwrap_or_else(|e| e.into_inner());
    st.unit = u32::from_le_bytes(unit_bytes);
    st.ft_start = u64::from_le_bytes(start_bytes);
    st.ft_end = u64::from_le_bytes(end_bytes);
    hr
}

/// `CDateGroupingDescription::Save` (`0x18056fdb0`): snapshots state without
/// holding the mutex across callbacks and writes 4 + 8 + 8 bytes in three
/// validated `IStream::Write` calls.
unsafe extern "win64" fn persist_save(
    this: *mut c_void,
    pstm: *mut c_void,
    _clear_dirty: BOOL,
) -> HRESULT {
    let Some(obj) = obj_from_persist(this).and_then(|p| DATES.pin(p)) else {
        return E_POINTER;
    };

    let st = *obj.lock().unwrap_or_else(|e| e.into_inner());

    let unit_bytes = st.unit.to_le_bytes();
    let hr = stream_transfer_exact(pstm, ISTREAM_SLOT_WRITE, unit_bytes.as_ptr(), 4);
    if hr < 0 {
        return hr;
    }

    let start_bytes = st.ft_start.to_le_bytes();
    let hr = stream_transfer_exact(pstm, ISTREAM_SLOT_WRITE, start_bytes.as_ptr(), 8);
    if hr < 0 {
        return hr;
    }

    let end_bytes = st.ft_end.to_le_bytes();
    stream_transfer_exact(pstm, ISTREAM_SLOT_WRITE, end_bytes.as_ptr(), 8)
}

/// `CDateGroupingDescription::GetSizeMax` (`0x180339440`: returns `E_NOTIMPL`).
unsafe extern "win64" fn persist_get_size_max(this: *mut c_void, _size: *mut u64) -> HRESULT {
    if obj_from_persist(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Export: windows.storage.dll #910 (CreateDateGroupDescription, ordinal-only)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` `#910` (`CreateDateGroupDescription`, RVA `0x570df0` ->
/// `CDateGroupingDescription::s_CreateInstance` `0x1805703c8`).
pub(super) unsafe extern "win64" fn create_date_group_description(
    unit: u32,
    ft_start: *const FILETIME,
    ft_end: *const FILETIME,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    // Snapshot inputs before clearing a possibly aliased output slot.
    let interval_start = read_filetime_checked(ft_start);
    let interval_end = read_filetime_checked(ft_end);
    let requested = read_guid_checked(riid);
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let start = match interval_start {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let end = match interval_end {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let iid = match requested {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let state = Arc::new(Mutex::new(DateGroupingState {
        unit,
        ft_start: start,
        ft_end: end,
    }));
    let obj = match DATES.alloc_interfaces([date_vtable(), persist_vtable()], state) {
        Ok(raw) => raw,
        Err(hr) => return hr,
    };
    let hr = qi_obj(obj, &iid, ppv);
    drop(DATES.release(obj));
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot, IID_IStream};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::shcore::IStream_Reset;
    use crate::misc::shlwapi::SHCreateMemStream;
    use crate::types::S_FALSE;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};

    const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as i32;
    const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;

    // 2024-01-01T00:00:00Z in 100ns intervals since 1601-01-01
    const FT_2024_01_01: u64 = 0x01DA_3C45_7689_C000;
    // 2024-12-31T23:59:59Z
    const FT_2024_12_31: u64 = 0x01DB_5BE0_1921_A980;
    // 2025-06-15T12:30:00Z
    const FT_2025_06_15: u64 = 0x01DB_DDF1_35FA_1400;
    // 2026-03-01T08:15:30Z
    const FT_2026_03_01: u64 = 0x01DC_A953_9156_3D00;

    const DATE_TIME_UNIT_YEAR: u32 = 0;
    const DATE_TIME_UNIT_MONTH: u32 = 1;
    const DATE_TIME_UNIT_DAY: u32 = 2;
    const DATE_TIME_UNIT_CUSTOM: u32 = 8;

    #[repr(C)]
    struct MockStream {
        vtbl: *const usize,
        refs: AtomicU32,
        read_data: Vec<u8>,
        read_pos: usize,
        written: Vec<u8>,
        read_sizes: Vec<u32>,
        write_sizes: Vec<u32>,
        fail_read_call: Option<(usize, HRESULT)>,
        fail_write_call: Option<(usize, HRESULT)>,
        short_read_call: Option<(usize, u32, HRESULT)>,
        short_write_call: Option<(usize, u32, HRESULT)>,
        tamper_read_after: Option<usize>,
        tamper_write_after: Option<usize>,
        tampered_vtbl: [usize; 5],
        reentrant_target: *mut c_void,
        reentrant_release_on_call: Option<usize>,
        reentrant_get_on_call: Option<usize>,
        reentrant_observed: Option<(u32, u64, u64)>,
    }

    static MOCK_STREAM_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0xDEAD_BEEF);

    fn mock_stream_vtable() -> *const usize {
        register_vtable_once(&MOCK_STREAM_VTBL, || {
            [
                mock_stream_qi as *const () as usize,
                mock_stream_add_ref as *const () as usize,
                mock_stream_release as *const () as usize,
                mock_stream_read as *const () as usize,
                mock_stream_write as *const () as usize,
            ]
        })
    }

    impl MockStream {
        fn new(read_data: Vec<u8>) -> Box<Self> {
            let vtbl = mock_stream_vtable();
            let mut tampered = [0usize; 5];
            unsafe {
                std::ptr::copy_nonoverlapping(vtbl, tampered.as_mut_ptr(), 5);
            }
            Box::new(Self {
                vtbl,
                refs: AtomicU32::new(1),
                read_data,
                read_pos: 0,
                written: Vec::new(),
                read_sizes: Vec::new(),
                write_sizes: Vec::new(),
                fail_read_call: None,
                fail_write_call: None,
                short_read_call: None,
                short_write_call: None,
                tamper_read_after: None,
                tamper_write_after: None,
                tampered_vtbl: tampered,
                reentrant_target: null_mut(),
                reentrant_release_on_call: None,
                reentrant_get_on_call: None,
                reentrant_observed: None,
            })
        }
    }

    unsafe extern "win64" fn mock_stream_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = null_mut();
        if riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IStream {
            mock_stream_add_ref(this);
            *ppv = this;
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_stream_add_ref(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockStream);
        s.refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_stream_release(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockStream);
        s.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_stream_read(
        this: *mut c_void,
        pv: *mut u8,
        cb: u32,
        pcb_read: *mut u32,
    ) -> HRESULT {
        let s = &mut *(this as *mut MockStream);
        s.read_sizes.push(cb);
        let call_idx = s.read_sizes.len();

        if s.reentrant_get_on_call == Some(call_idx) && !s.reentrant_target.is_null() {
            let mut u = 0u32;
            let mut a = FILETIME::default();
            let mut b = FILETIME::default();
            let hr = com_call_slot(
                s.reentrant_target,
                3,
                &mut u as *mut u32 as u64,
                &mut a as *mut FILETIME as u64,
                &mut b as *mut FILETIME as u64,
            );
            assert_eq!(hr, S_OK);
            s.reentrant_observed = Some((u, filetime_to_u64(a), filetime_to_u64(b)));
        }
        if s.reentrant_release_on_call == Some(call_idx) && !s.reentrant_target.is_null() {
            let _ = com_call_release(s.reentrant_target);
            s.reentrant_target = null_mut();
        }

        if let Some((n, hr)) = s.fail_read_call {
            if n == call_idx {
                if !pcb_read.is_null() {
                    pcb_read.write_unaligned(0);
                }
                return hr;
            }
        }
        if let Some((n, short_cb, hr)) = s.short_read_call {
            if n == call_idx {
                let avail = s.read_data.len().saturating_sub(s.read_pos);
                let copy = (short_cb as usize).min(cb as usize).min(avail);
                if copy > 0 {
                    std::ptr::copy_nonoverlapping(s.read_data.as_ptr().add(s.read_pos), pv, copy);
                    s.read_pos += copy;
                }
                if !pcb_read.is_null() {
                    pcb_read.write_unaligned(copy as u32);
                }
                return hr;
            }
        }

        let avail = s.read_data.len().saturating_sub(s.read_pos);
        let copy = (cb as usize).min(avail);
        if copy > 0 {
            std::ptr::copy_nonoverlapping(s.read_data.as_ptr().add(s.read_pos), pv, copy);
            s.read_pos += copy;
        }
        if !pcb_read.is_null() {
            pcb_read.write_unaligned(copy as u32);
        }
        if s.tamper_read_after == Some(call_idx) {
            s.tampered_vtbl[ISTREAM_SLOT_READ] = &NON_EXEC_SENTINEL as *const AtomicU32 as usize;
            s.vtbl = s.tampered_vtbl.as_ptr();
        }
        if copy == cb as usize {
            S_OK
        } else {
            S_FALSE
        }
    }

    unsafe extern "win64" fn mock_stream_write(
        this: *mut c_void,
        pv: *const u8,
        cb: u32,
        pcb_written: *mut u32,
    ) -> HRESULT {
        let s = &mut *(this as *mut MockStream);
        s.write_sizes.push(cb);
        let call_idx = s.write_sizes.len();

        if s.reentrant_get_on_call == Some(call_idx) && !s.reentrant_target.is_null() {
            let mut u = 0u32;
            let mut a = FILETIME::default();
            let mut b = FILETIME::default();
            let hr = com_call_slot(
                s.reentrant_target,
                3,
                &mut u as *mut u32 as u64,
                &mut a as *mut FILETIME as u64,
                &mut b as *mut FILETIME as u64,
            );
            assert_eq!(hr, S_OK);
            s.reentrant_observed = Some((u, filetime_to_u64(a), filetime_to_u64(b)));
        }
        if s.reentrant_release_on_call == Some(call_idx) && !s.reentrant_target.is_null() {
            let _ = com_call_release(s.reentrant_target);
            s.reentrant_target = null_mut();
        }

        if let Some((n, hr)) = s.fail_write_call {
            if n == call_idx {
                if !pcb_written.is_null() {
                    pcb_written.write_unaligned(0);
                }
                return hr;
            }
        }
        if let Some((n, short_cb, hr)) = s.short_write_call {
            if n == call_idx {
                let copy = (short_cb as usize).min(cb as usize);
                if copy > 0 {
                    s.written
                        .extend_from_slice(std::slice::from_raw_parts(pv, copy));
                }
                if !pcb_written.is_null() {
                    pcb_written.write_unaligned(copy as u32);
                }
                return hr;
            }
        }

        if cb > 0 {
            s.written
                .extend_from_slice(std::slice::from_raw_parts(pv, cb as usize));
        }
        if !pcb_written.is_null() {
            pcb_written.write_unaligned(cb);
        }
        if s.tamper_write_after == Some(call_idx) {
            s.tampered_vtbl[ISTREAM_SLOT_WRITE] = &NON_EXEC_SENTINEL as *const AtomicU32 as usize;
            s.vtbl = s.tampered_vtbl.as_ptr();
        }
        S_OK
    }

    unsafe fn call_get(
        date_iface: *mut c_void,
        p_unit: *mut u32,
        pft_start: *mut FILETIME,
        pft_end: *mut FILETIME,
    ) -> HRESULT {
        com_call_slot(
            date_iface,
            3,
            p_unit as u64,
            pft_start as u64,
            pft_end as u64,
        )
    }

    unsafe fn call_set(
        date_iface: *mut c_void,
        unit: u32,
        pft_start: *const FILETIME,
        pft_end: *const FILETIME,
    ) -> HRESULT {
        com_call_slot(date_iface, 4, unit as u64, pft_start as u64, pft_end as u64)
    }

    #[test]
    fn create_get_set_and_com_identity() {
        unsafe {
            let start = FILETIME::from_u64(FT_2024_01_01);
            let end = FILETIME::from_u64(FT_2024_12_31);
            let mut date_ptr: LPVOID = null_mut();
            let hr = create_date_group_description(
                DATE_TIME_UNIT_YEAR,
                &start,
                &end,
                &IID_IDATE_GROUPING_DESCRIPTION,
                &mut date_ptr,
            );
            assert_eq!(hr, S_OK);
            assert!(!date_ptr.is_null());

            let mut forged = [date_vtable(), persist_vtable()];
            assert_eq!(date_add_ref(forged.as_mut_ptr().cast()), 0);
            assert_eq!(persist_release(forged.as_mut_ptr().add(1).cast()), 0);
            assert_eq!(date_qi(date_ptr, &IID_IUnknown, date_ptr.cast()), E_POINTER);
            // Read back initial values.
            let mut u = 99u32;
            let mut got_s = FILETIME::default();
            let mut got_e = FILETIME::default();
            assert_eq!(call_get(date_ptr, &mut u, &mut got_s, &mut got_e), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_YEAR);
            assert_eq!(filetime_to_u64(got_s), FT_2024_01_01);
            assert_eq!(filetime_to_u64(got_e), FT_2024_12_31);

            // SetDateUnitAndInterval: NULL pftStart leaves ftStart intact; NULL pftEnd leaves ftEnd intact.
            let mid = FILETIME::from_u64(FT_2025_06_15);
            let end2 = FILETIME::from_u64(FT_2026_03_01);
            assert_eq!(
                call_set(date_ptr, DATE_TIME_UNIT_MONTH, null_mut(), &end2),
                S_OK
            );
            assert_eq!(call_get(date_ptr, &mut u, &mut got_s, &mut got_e), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_MONTH);
            assert_eq!(filetime_to_u64(got_s), FT_2024_01_01);
            assert_eq!(filetime_to_u64(got_e), FT_2026_03_01);

            assert_eq!(
                call_set(date_ptr, DATE_TIME_UNIT_CUSTOM, &mid, null_mut()),
                S_OK
            );
            assert_eq!(call_get(date_ptr, &mut u, &mut got_s, &mut got_e), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_CUSTOM);
            assert_eq!(filetime_to_u64(got_s), FT_2025_06_15);
            assert_eq!(filetime_to_u64(got_e), FT_2026_03_01);

            assert_eq!(call_set(date_ptr, u32::MAX, null_mut(), null_mut()), S_OK);
            assert_eq!(call_get(date_ptr, &mut u, &mut got_s, &mut got_e), S_OK);
            assert_eq!(u, u32::MAX);
            assert_eq!(filetime_to_u64(got_s), FT_2025_06_15);
            assert_eq!(filetime_to_u64(got_e), FT_2026_03_01);

            // COM identity across offset 0 (IDateGroupingDescription / IUnknown)
            // and offset +8 (IPersistStream / IPersist).
            let mut ps_ptr: LPVOID = null_mut();
            let mut p_ptr: LPVOID = null_mut();
            let mut unk_from_date: LPVOID = null_mut();
            let mut unk_from_ps: LPVOID = null_mut();
            let mut date_from_ps: LPVOID = null_mut();
            let mut bad_ptr: LPVOID = 0x1234usize as LPVOID;

            assert_eq!(
                com_call_qi(date_ptr, &IID_IPERSIST_STREAM, &mut ps_ptr),
                S_OK
            );
            assert_eq!(com_call_qi(date_ptr, &IID_IPersist, &mut p_ptr), S_OK);
            assert!(!ps_ptr.is_null());
            assert_ne!(ps_ptr, date_ptr);
            assert_eq!(ps_ptr, p_ptr);

            assert_eq!(
                com_call_qi(date_ptr, &IID_IUnknown, &mut unk_from_date),
                S_OK
            );
            assert_eq!(com_call_qi(ps_ptr, &IID_IUnknown, &mut unk_from_ps), S_OK);
            assert_eq!(unk_from_date, date_ptr);
            assert_eq!(unk_from_ps, date_ptr);

            assert_eq!(
                com_call_qi(ps_ptr, &IID_IDATE_GROUPING_DESCRIPTION, &mut date_from_ps),
                S_OK
            );
            assert_eq!(date_from_ps, date_ptr);

            assert_eq!(
                com_call_qi(ps_ptr, &IID_IStream, &mut bad_ptr),
                E_NOINTERFACE
            );
            assert!(bad_ptr.is_null());

            // Shared refcount across both interfaces.
            assert_eq!(com_call_add_ref(ps_ptr), 7);
            assert_eq!(com_call_release(date_ptr), 6);
            assert_eq!(com_call_release(date_from_ps), 5);
            assert_eq!(com_call_release(unk_from_ps), 4);
            assert_eq!(com_call_release(unk_from_date), 3);
            assert_eq!(com_call_release(p_ptr), 2);
            assert_eq!(com_call_release(ps_ptr), 1);
            assert_eq!(com_call_release(date_ptr), 0);
        }
    }

    #[test]
    fn persist_stream_wire_format_and_memstream_roundtrip() {
        unsafe {
            let start = FILETIME::from_u64(FT_2024_01_01);
            let end = FILETIME::from_u64(FT_2024_12_31);
            let mut ps1: LPVOID = null_mut();
            assert_eq!(
                create_date_group_description(
                    DATE_TIME_UNIT_DAY,
                    &start,
                    &end,
                    &IID_IPERSIST_STREAM,
                    &mut ps1,
                ),
                S_OK
            );

            // Retail GetClassID / IsDirty / GetSizeMax all return E_NOTIMPL without touching outputs.
            let mut clsid = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            let mut max_sz = 0x5555_6666_7777_8888u64;
            assert_eq!(
                com_call_slot(ps1, 3, &mut clsid as *mut Guid as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(com_call_slot(ps1, 3, 0, 0, 0), E_NOTIMPL);
            assert_eq!(clsid, guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"));
            assert_eq!(com_call_slot(ps1, 4, 0, 0, 0), E_NOTIMPL);
            assert_eq!(
                com_call_slot(ps1, 7, &mut max_sz as *mut u64 as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(com_call_slot(ps1, 7, 0, 0, 0), E_NOTIMPL);
            assert_eq!(max_sz, 0x5555_6666_7777_8888u64);

            // Verify exact 3-call (4 + 8 + 8) wire format via MockStream.
            let mut mock = MockStream::new(Vec::new());
            let mock_ptr = (&mut *mock as *mut MockStream).cast::<c_void>();
            assert_eq!(com_call_slot(ps1, 6, mock_ptr as u64, 1, 0), S_OK);
            assert_eq!(mock.write_sizes, vec![4, 8, 8]);
            assert_eq!(mock.written.len(), 20);
            assert_eq!(&mock.written[0..4], &DATE_TIME_UNIT_DAY.to_le_bytes());
            assert_eq!(&mock.written[4..12], &FT_2024_01_01.to_le_bytes());
            assert_eq!(&mock.written[12..20], &FT_2024_12_31.to_le_bytes());

            // Real SHCreateMemStream Save -> Reset -> Load roundtrip into a second object.
            let mem_stm = SHCreateMemStream(null_mut(), 0);
            assert!(!mem_stm.is_null());
            assert_eq!(com_call_slot(ps1, 6, mem_stm as u64, 0, 0), S_OK);
            assert_eq!(IStream_Reset(mem_stm), S_OK);

            let zero = FILETIME::from_u64(0);
            let mut date2: LPVOID = null_mut();
            assert_eq!(
                create_date_group_description(
                    99,
                    &zero,
                    &zero,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    &mut date2,
                ),
                S_OK
            );
            let mut ps2: LPVOID = null_mut();
            assert_eq!(com_call_qi(date2, &IID_IPERSIST_STREAM, &mut ps2), S_OK);
            assert_eq!(com_call_slot(ps2, 5, mem_stm as u64, 0, 0), S_OK);

            let mut u = 0u32;
            let mut got_s = FILETIME::default();
            let mut got_e = FILETIME::default();
            assert_eq!(call_get(date2, &mut u, &mut got_s, &mut got_e), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_DAY);
            assert_eq!(filetime_to_u64(got_s), FT_2024_01_01);
            assert_eq!(filetime_to_u64(got_e), FT_2024_12_31);

            assert_eq!(com_call_release(mem_stm), 0);
            assert_eq!(com_call_release(ps2), 1);
            assert_eq!(com_call_release(date2), 0);
            assert_eq!(com_call_release(ps1), 0);
        }
    }

    #[test]
    fn negative_guards_unaligned_and_page_boundaries() {
        unsafe {
            let start = FILETIME::from_u64(FT_2024_01_01);
            let end = FILETIME::from_u64(FT_2024_12_31);

            // Null & unsupported IID guards on CreateDateGroupDescription.
            assert_eq!(
                create_date_group_description(
                    0,
                    &start,
                    &end,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    null_mut(),
                ),
                E_POINTER
            );
            let mut out: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(
                create_date_group_description(
                    0,
                    null_mut(),
                    &end,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());

            out = 0x1234usize as LPVOID;
            assert_eq!(
                create_date_group_description(
                    0,
                    &start,
                    null_mut(),
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());

            out = 0x1234usize as LPVOID;
            assert_eq!(
                create_date_group_description(0, &start, &end, null_mut(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            out = 0x1234usize as LPVOID;
            assert_eq!(
                create_date_group_description(0, &start, &end, &IID_IStream, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Allocate 3 pages: [RW][NOACCESS][RO] to test straddling and read-only outputs.
            let page = 0x4000usize;
            let region = VirtualAlloc(
                null_mut(),
                page * 3,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let mut old = 0u32;
            let guard_page = (region as *mut u8).add(page);
            let ro_page = (region as *mut u8).add(page * 2);
            assert_ne!(
                VirtualProtect(guard_page.cast(), page, PAGE_NOACCESS, &mut old),
                0
            );
            assert_ne!(
                VirtualProtect(ro_page.cast(), page, PAGE_READONLY, &mut old),
                0
            );

            // Straddling pointers into PAGE_NOACCESS must fail cleanly with E_POINTER.
            out = 0x1234usize as LPVOID;
            assert_eq!(
                create_date_group_description(
                    0,
                    guard_page.sub(4).cast(),
                    &end,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());

            assert_eq!(
                create_date_group_description(
                    0,
                    &start,
                    &end,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    ro_page.cast(),
                ),
                E_POINTER
            );

            // Unaligned inputs & outputs at odd byte offsets succeed cleanly.
            let base = region as *mut u8;
            base.add(1).cast::<FILETIME>().write_unaligned(start);
            base.add(11).cast::<FILETIME>().write_unaligned(end);
            base.add(21)
                .cast::<Guid>()
                .write_unaligned(IID_IDATE_GROUPING_DESCRIPTION);
            let unaligned_out = base.add(41).cast::<LPVOID>();
            assert_eq!(
                create_date_group_description(
                    DATE_TIME_UNIT_MONTH,
                    base.add(1).cast(),
                    base.add(11).cast(),
                    base.add(21).cast(),
                    unaligned_out,
                ),
                S_OK
            );
            let date_ptr = unaligned_out.read_unaligned();
            assert!(!date_ptr.is_null());

            let u_out = base.add(61).cast::<u32>();
            let s_out = base.add(67).cast::<FILETIME>();
            let e_out = base.add(77).cast::<FILETIME>();
            assert_eq!(call_get(date_ptr, u_out, s_out, e_out), S_OK);
            assert_eq!(u_out.read_unaligned(), DATE_TIME_UNIT_MONTH);
            assert_eq!(filetime_to_u64(s_out.read_unaligned()), FT_2024_01_01);
            assert_eq!(filetime_to_u64(e_out.read_unaligned()), FT_2024_12_31);

            // GetDateUnitAndInterval rejects null / RO / NOACCESS without partial writes.
            u_out.write_unaligned(0xCAFE_BABE);
            s_out.write_unaligned(FILETIME::from_u64(0x1111_2222_3333_4444));
            assert_eq!(call_get(date_ptr, u_out, s_out, ro_page.cast()), E_POINTER);
            assert_eq!(u_out.read_unaligned(), 0xCAFE_BABE);
            assert_eq!(
                filetime_to_u64(s_out.read_unaligned()),
                0x1111_2222_3333_4444
            );
            assert_eq!(call_get(date_ptr, null_mut(), s_out, e_out), E_POINTER);
            assert_eq!(call_get(date_ptr, u_out, null_mut(), e_out), E_POINTER);
            assert_eq!(call_get(date_ptr, u_out, s_out, null_mut()), E_POINTER);

            // SetDateUnitAndInterval with invalid pftEnd leaves unit & ftStart unmutated.
            let new_start = FILETIME::from_u64(FT_2025_06_15);
            assert_eq!(
                call_set(
                    date_ptr,
                    DATE_TIME_UNIT_CUSTOM,
                    &new_start,
                    guard_page.cast()
                ),
                E_POINTER
            );
            let mut u = 0u32;
            let mut gs = FILETIME::default();
            let mut ge = FILETIME::default();
            assert_eq!(call_get(date_ptr, &mut u, &mut gs, &mut ge), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_MONTH);
            assert_eq!(filetime_to_u64(gs), FT_2024_01_01);
            assert_eq!(filetime_to_u64(ge), FT_2024_12_31);

            assert_eq!(com_call_release(date_ptr), 0);
            assert_ne!(VirtualFree(region, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn stream_errors_short_transfers_tampering_and_reentrancy() {
        unsafe {
            let start = FILETIME::from_u64(FT_2024_01_01);
            let end = FILETIME::from_u64(FT_2024_12_31);
            let mut date_ptr: LPVOID = null_mut();
            assert_eq!(
                create_date_group_description(
                    DATE_TIME_UNIT_YEAR,
                    &start,
                    &end,
                    &IID_IDATE_GROUPING_DESCRIPTION,
                    &mut date_ptr,
                ),
                S_OK
            );
            let mut ps: LPVOID = null_mut();
            assert_eq!(com_call_qi(date_ptr, &IID_IPERSIST_STREAM, &mut ps), S_OK);

            // Null stream and NULL slot vtable guards.
            assert_eq!(com_call_slot(ps, 5, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(ps, 6, 0, 0, 0), E_POINTER);

            let zero_vtbl = [0usize; 5];
            let mut null_slot_stm = zero_vtbl.as_ptr();
            let null_slot_ptr = (&mut null_slot_stm as *mut *const usize).cast::<c_void>();
            assert_eq!(com_call_slot(ps, 5, null_slot_ptr as u64, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(ps, 6, null_slot_ptr as u64, 0, 0), E_NOTIMPL);

            // Non-executable slot target rejected before dispatch.
            let bad_vtbl = [
                0usize,
                0,
                0,
                &NON_EXEC_SENTINEL as *const AtomicU32 as usize,
                &NON_EXEC_SENTINEL as *const AtomicU32 as usize,
            ];
            let mut bad_stm = bad_vtbl.as_ptr();
            let bad_stm_ptr = (&mut bad_stm as *mut *const usize).cast::<c_void>();
            assert_eq!(com_call_slot(ps, 5, bad_stm_ptr as u64, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(ps, 6, bad_stm_ptr as u64, 0, 0), E_POINTER);

            // Prepare valid 20-byte payload for 2025..2026.
            let mut payload = Vec::with_capacity(20);
            payload.extend_from_slice(&DATE_TIME_UNIT_CUSTOM.to_le_bytes());
            payload.extend_from_slice(&FT_2025_06_15.to_le_bytes());
            payload.extend_from_slice(&FT_2026_03_01.to_le_bytes());

            // Short read on call #2 returns E_FAIL, stops before call #3, leaves state intact.
            let mut m_short = MockStream::new(payload.clone());
            m_short.short_read_call = Some((2, 4, S_OK));
            assert_eq!(
                com_call_slot(ps, 5, (&mut *m_short as *mut MockStream) as u64, 0, 0),
                E_FAIL
            );
            assert_eq!(m_short.read_sizes, vec![4, 8]);

            // Stream error propagation on call #3 leaves state intact.
            let mut m_err = MockStream::new(payload.clone());
            m_err.fail_read_call = Some((3, STG_E_READFAULT));
            assert_eq!(
                com_call_slot(ps, 5, (&mut *m_err as *mut MockStream) as u64, 0, 0),
                STG_E_READFAULT
            );
            assert_eq!(m_err.read_sizes, vec![4, 8, 8]);

            // Mid-Load vtable tampering after call #1 caught before call #2; state intact.
            let mut m_tamper_r = MockStream::new(payload.clone());
            m_tamper_r.tamper_read_after = Some(1);
            assert_eq!(
                com_call_slot(ps, 5, (&mut *m_tamper_r as *mut MockStream) as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(m_tamper_r.read_sizes, vec![4]);

            // Confirm original state remained untouched across all failed Loads.
            let mut u = 0u32;
            let mut gs = FILETIME::default();
            let mut ge = FILETIME::default();
            assert_eq!(call_get(date_ptr, &mut u, &mut gs, &mut ge), S_OK);
            assert_eq!(u, DATE_TIME_UNIT_YEAR);
            assert_eq!(filetime_to_u64(gs), FT_2024_01_01);
            assert_eq!(filetime_to_u64(ge), FT_2024_12_31);

            // Short write, error propagation, and mid-Save vtable tampering.
            let mut m_sw = MockStream::new(Vec::new());
            m_sw.short_write_call = Some((2, 3, S_OK));
            assert_eq!(
                com_call_slot(ps, 6, (&mut *m_sw as *mut MockStream) as u64, 0, 0),
                E_FAIL
            );
            assert_eq!(m_sw.write_sizes, vec![4, 8]);

            let mut m_ew = MockStream::new(Vec::new());
            m_ew.fail_write_call = Some((3, STG_E_MEDIUMFULL));
            assert_eq!(
                com_call_slot(ps, 6, (&mut *m_ew as *mut MockStream) as u64, 0, 0),
                STG_E_MEDIUMFULL
            );
            assert_eq!(m_ew.write_sizes, vec![4, 8, 8]);

            let mut m_tamper_w = MockStream::new(Vec::new());
            m_tamper_w.tamper_write_after = Some(1);
            assert_eq!(
                com_call_slot(ps, 6, (&mut *m_tamper_w as *mut MockStream) as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(m_tamper_w.write_sizes, vec![4]);

            // Reentrant GetDateUnitAndInterval during Save (must not deadlock!).
            let mut m_re_save = MockStream::new(Vec::new());
            m_re_save.reentrant_target = date_ptr;
            m_re_save.reentrant_get_on_call = Some(2);
            assert_eq!(
                com_call_slot(ps, 6, (&mut *m_re_save as *mut MockStream) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                m_re_save.reentrant_observed,
                Some((DATE_TIME_UNIT_YEAR, FT_2024_01_01, FT_2024_12_31))
            );

            // Reentrant Release dropping the caller's last external ref during Load
            // must leave the pinned private state alive.
            assert_eq!(com_call_release(date_ptr), 1); // only `ps` remains
            let mut m_re_load = MockStream::new(payload);
            m_re_load.reentrant_target = ps;
            m_re_load.reentrant_release_on_call = Some(2);
            assert_eq!(
                com_call_slot(ps, 5, (&mut *m_re_load as *mut MockStream) as u64, 0, 0),
                S_OK
            );
            assert_eq!(m_re_load.read_sizes, vec![4, 8, 8]);
            assert!(!DATES.contains(date_ptr as usize));
        }
    }
}
