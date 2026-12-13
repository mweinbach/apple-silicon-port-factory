//! Local OLE presentation cache. Adapted from Wine 12.0-rc2
//! dlls/ole32/{datacache.c,ole2.c}, include/{objidl.idl,oleidl.idl}, libs/uuid/uuid.c
//! and dlls/ole32/ole32.spec, LGPL-2.1-or-later.
//! Copyright 1999 Francis Beaudet, 2000 Abey George,
//! 2000 Alexandre Julliard and Francois Gouget.
//! Copyright 1995 Martin von Loewis, 1999 Noel Borthwick,
//! 1999-2000 Marcus Meissner, 2005 Juan Lang, 2011 Adam Martinson for CodeWeavers.
//!
//! Presentations are immutable copies. Ownership transferred through SetData
//! is tracked separately so that a replaced STGMEDIUM can be released after
//! the state lock is dropped. All calls back into COM follow the same rule.

use super::advisory::{cache_enum, method, request_medium, writable};
use super::clipboard::{
    copy_target, decode_target, encode_target, new_enumerator, Format, FormatEtc, Medium,
};
use super::marshal::{create_metafile_pict, read_metafile_pict};
use super::ole_storage::{read_exact, storage_stream, write_exact};
use super::{CoTaskMemAlloc, ReleaseStgMedium, TYMED_GDI, TYMED_HGLOBAL};
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, ComObj, ComPtr, Guid,
    IID_IPersist as IID_PERSIST, IID_IUnknown as IID_UNKNOWN,
};
use crate::kernel32::memory::{
    inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::misc::{coml2, gdi32};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};
use crate::user32::{
    misc::{GetClipboardFormatNameA, RegisterClipboardFormatA},
    RECT,
};
use std::ffi::c_void;
use std::ptr::{addr_of, addr_of_mut, copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const IID_CACHE: Guid = guid("0000011e-0000-0000-c000-000000000046");
const IID_CACHE2: Guid = guid("00000128-0000-0000-c000-000000000046");
const IID_CONTROL: Guid = guid("00000129-0000-0000-c000-000000000046");
const IID_DATA: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_VIEW: Guid = guid("0000010d-0000-0000-c000-000000000046");
const IID_VIEW2: Guid = guid("00000127-0000-0000-c000-000000000046");
const IID_PERSIST_STORAGE: Guid = guid("0000010a-0000-0000-c000-000000000046");
const IID_ADVISE_SINK: Guid = guid("0000010f-0000-0000-c000-000000000046");
const CLSID_DIB: Guid = guid("00000316-0000-0000-c000-000000000046");
const CLSID_METAFILE: Guid = guid("00000315-0000-0000-c000-000000000046");
const CLSID_ENHMETAFILE: Guid = guid("00000319-0000-0000-c000-000000000046");

const OLE_E_ADVISENOTSUPPORTED: HRESULT = 0x8004_0003u32 as i32;
const OLE_E_NOCONNECTION: HRESULT = 0x8004_0004u32 as i32;
const OLE_E_BLANK: HRESULT = 0x8004_0007u32 as i32;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as i32;
const DV_E_STGMEDIUM: HRESULT = 0x8004_0066u32 as i32;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as i32;
const DV_E_CLIPFORMAT: HRESULT = 0x8004_006au32 as i32;
const VIEW_E_DRAW: HRESULT = 0x8004_0140u32 as i32;
const CACHE_S_FORMATETC_NOTSUPPORTED: HRESULT = 0x0004_0170;
const CACHE_E_NOCACHE_UPDATED: HRESULT = 0x8004_0170u32 as i32;
const CACHE_S_SAMECACHE: HRESULT = 0x0004_0171;
const DATA_S_SAMEFORMATETC: HRESULT = 0x0004_0130;
const CO_E_ALREADYINITIALIZED: HRESULT = 0x8004_01f1u32 as i32;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;

const CF_BITMAP: u16 = 2;
const CF_METAFILEPICT: u16 = 3;
const CF_DIB: u16 = 8;
const CF_ENHMETAFILE: u16 = 14;
const TYMED_MFPICT: u32 = 32;
const TYMED_ENHMF: u32 = 64;
const DVASPECT_CONTENT: u32 = 1;
const DVASPECT_ICON: u32 = 4;
const ADVF_NODATA: u32 = 1;
const ADVF_PRIMEFIRST: u32 = 2;
const ADVF_ONLYONCE: u32 = 4;
const ADVFCACHE_ONSAVE: u32 = 32;
const ADVF_DATAONSTOP: u32 = 64;
const UPDFCACHE_NODATACACHE: u32 = 1;
const UPDFCACHE_ONSAVECACHE: u32 = 2;
const UPDFCACHE_ONSTOPCACHE: u32 = 4;
const UPDFCACHE_NORMALCACHE: u32 = 8;
const UPDFCACHE_IFBLANK: u32 = 16;
const UPDFCACHE_ONLYIFBLANK: u32 = 0x8000_0000;
const UPDFCACHE_ALLBUTNODATACACHE: u32 = !(UPDFCACHE_ONLYIFBLANK | UPDFCACHE_NODATACACHE);
const DISCARDCACHE_SAVEIFDIRTY: u32 = 0;
const DISCARDCACHE_NOSAVE: u32 = 1;

type Fallible<T> = Result<T, HRESULT>;

fn hresult(status: Fallible<()>) -> HRESULT {
    match status {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn read_input<T: Copy>(ptr: *const T) -> Fallible<T> {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<T>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    Ok(ptr.read_unaligned())
}

pub(super) unsafe fn owned_format(input: *const FormatEtc) -> Fallible<Format> {
    let fmt = read_input(input)?;
    Ok(Format {
        cf: fmt.cf,
        target: copy_target(fmt.ptd)?,
        aspect: fmt.aspect,
        index: fmt.index,
        tymed: fmt.tymed,
    })
}

pub(super) fn caller_format(format: &mut Format) -> FormatEtc {
    let target = if format.target.is_empty() {
        null_mut()
    } else {
        format.target.as_mut_ptr()
    };
    format.raw(target)
}

fn canonical(format: &mut Format) {
    if format.cf == CF_BITMAP && format.tymed == TYMED_GDI {
        format.cf = CF_DIB;
        format.tymed = TYMED_HGLOBAL;
    }
    if format.cf == 0 && format.aspect == DVASPECT_ICON {
        format.cf = CF_METAFILEPICT;
        format.tymed = TYMED_MFPICT;
    }
}

fn format_status(format: &Format) -> HRESULT {
    if format.aspect == DVASPECT_ICON && format.cf != CF_METAFILEPICT {
        return DV_E_FORMATETC;
    }
    match (format.cf, format.tymed) {
        (0, _) | (CF_DIB, TYMED_HGLOBAL) | (CF_METAFILEPICT, TYMED_MFPICT) => S_OK,
        (CF_ENHMETAFILE, TYMED_ENHMF) | (_, TYMED_HGLOBAL) => CACHE_S_FORMATETC_NOTSUPPORTED,
        _ => DV_E_TYMED,
    }
}

fn matches_format(left: &Format, right: &Format) -> bool {
    left.cf == right.cf
        && left.aspect == right.aspect
        && left.index == right.index
        && (left.cf == 0 || left.tymed == right.tymed)
        && left.target == right.target
}

fn static_format(class: Guid) -> Option<Format> {
    let (cf, tymed) = match class {
        CLSID_DIB => (CF_DIB, TYMED_HGLOBAL),
        CLSID_METAFILE => (CF_METAFILEPICT, TYMED_MFPICT),
        CLSID_ENHMETAFILE => (CF_ENHMETAFILE, TYMED_ENHMF),
        _ => return None,
    };
    Some(Format {
        cf,
        tymed,
        target: Vec::new(),
        aspect: DVASPECT_CONTENT,
        index: -1,
    })
}

struct Transferred {
    tymed: u32,
    data: usize,
    release: usize,
}

impl Drop for Transferred {
    fn drop(&mut self) {
        let mut medium = Medium {
            tymed: self.tymed,
            data: self.data as *mut _,
            release: self.release as *mut _,
        };
        unsafe {
            ReleaseStgMedium(addr_of_mut!(medium).cast());
        }
    }
}

// A WMF's mapping mode and HIMETRIC extents are fields of METAFILEPICT.
// Keep them separate from the actual file bytes and never serialize a handle.
#[derive(Clone)]
enum Payload {
    Bytes(Arc<[u8]>),
    Wmf { metrics: [i32; 3], bits: Arc<[u8]> },
}

impl Payload {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Wmf { bits, .. } => bits,
        }
    }

    fn extent(&self, round: bool) -> Fallible<[i32; 2]> {
        match self {
            Self::Bytes(bytes) => Dib::parse(bytes)?.extent(round),
            Self::Wmf {
                metrics: [_, x, y], ..
            } => Ok([*x, *y]),
        }
    }

    unsafe fn from_picture(handle: *mut c_void) -> Fallible<Self> {
        let (metrics, file) = read_metafile_pict(handle as usize).map_err(|_| DV_E_STGMEDIUM)?;
        let bits = gdi32::metafile_bits(file).ok_or(DV_E_STGMEDIUM)?;
        Ok(Self::Wmf { metrics, bits })
    }

    fn from_wmf(bits: &[u8], x: i32, y: i32) -> Fallible<Self> {
        if crate::misc::gdiplus::validated_wmf_len(bits) != Some(bits.len()) {
            return Err(STG_E_READFAULT);
        }
        Ok(Self::Wmf {
            metrics: [MM_ANISOTROPIC, x, y],
            bits: Arc::from(bits),
        })
    }
}

struct Presentation {
    payload: Payload,
    _transfer: Option<Transferred>,
}

struct Entry {
    id: u32,
    format: Format,
    flags: u32,
    value: Option<Presentation>,
    // A saved backing copy survives DiscardCache until HandsOffStorage.
    saved: Option<Payload>,
    subscription: Option<Subscription>,
}

impl Entry {
    fn new(id: u32, format: Format, flags: u32) -> Self {
        Self {
            id,
            format,
            flags,
            value: None,
            saved: None,
            subscription: None,
        }
    }

    fn payload(&self) -> Option<Payload> {
        self.value
            .as_ref()
            .map(|v| v.payload.clone())
            .or_else(|| self.saved.clone())
    }

    fn eligible(&self, mode: u32) -> bool {
        let blank = self.value.is_none();
        if !blank && mode & UPDFCACHE_ONLYIFBLANK != 0 {
            return false;
        }
        (mode & UPDFCACHE_NODATACACHE != 0 && self.flags & ADVF_NODATA != 0)
            || (mode & UPDFCACHE_ONSAVECACHE != 0 && self.flags & ADVFCACHE_ONSAVE != 0)
            || (mode & UPDFCACHE_ONSTOPCACHE != 0 && self.flags & ADVF_DATAONSTOP != 0)
            // PRIMEFIRST also requests an initial delivery. Later normal
            // refreshes must keep this live presentation up to date.
            || (mode & UPDFCACHE_NORMALCACHE != 0 && self.flags & !ADVF_PRIMEFIRST == 0)
            || (mode & UPDFCACHE_IFBLANK != 0 && blank && self.flags & ADVF_NODATA == 0)
    }
}

#[derive(Clone)]
struct ViewSink {
    listener: Arc<ComPtr>,
    aspects: u32,
    flags: u32,
}

#[derive(Clone)]
struct Frozen {
    token: u32,
    aspect: u32,
    index: i32,
    payload: Payload,
    changed: bool,
}

struct State {
    class: Guid,
    next_id: u32,
    entries: Vec<Entry>,
    dirty: bool,
    revision: u64,
    storage: Option<Arc<ComPtr>>,
    saved_count: usize,
    view: Option<ViewSink>,
    next_token: u32,
    frozen: Vec<Frozen>,
    running: Option<Arc<Running>>,
}

type Shared = Arc<Mutex<State>>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(class: Guid) -> Self {
        let mut entries = Vec::new();
        if let Some(fmt) = static_format(class) {
            entries.push(Entry::new(1, fmt, 0));
        }
        Self {
            class,
            next_id: 2,
            dirty: !entries.is_empty(),
            entries,
            revision: 0,
            storage: None,
            saved_count: 0,
            view: None,
            next_token: 1,
            frozen: Vec::new(),
            running: None,
        }
    }

    fn touch(&mut self) {
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
    }

    fn formats(&self) -> Vec<(Format, u32, u32)> {
        let mut formats = Vec::new();
        for entry in &self.entries {
            formats.push((entry.format.clone(), entry.flags, entry.id));
            if entry.format.cf == CF_DIB {
                let mut bitmap = entry.format.clone();
                bitmap.cf = CF_BITMAP;
                bitmap.tymed = TYMED_GDI;
                formats.push((bitmap, entry.flags, entry.id));
            }
        }
        formats
    }

    fn picture(&self, aspect: u32, index: i32) -> Fallible<Payload> {
        if let Some(view) = self
            .frozen
            .iter()
            .find(|v| v.aspect == aspect && v.index == index)
        {
            return Ok(view.payload.clone());
        }
        self.entries
            .iter()
            .filter(|e| {
                e.format.aspect == aspect
                    && e.format.index == index
                    && matches!(
                        (e.format.cf, e.format.tymed),
                        (CF_DIB, TYMED_HGLOBAL) | (CF_METAFILEPICT, TYMED_MFPICT)
                    )
            })
            .find_map(Entry::payload)
            .ok_or(OLE_E_BLANK)
    }
}

// Each tear-off points back to the same stable allocation. IUnknown on an
// unaggregated cache is IOleCache2, while an outer object receives only the
// nondelegating unknown and owns the lifetime of that reference.
#[repr(C)]
struct Interface {
    table: *const usize,
    owner: *mut Cache,
}

struct Cache {
    refs: AtomicU32,
    outer: *mut c_void,
    inner: Interface,
    cache: Interface,
    data: Interface,
    control: Interface,
    view: Interface,
    persist: Interface,
    state: Shared,
}

type This = *mut Interface;

unsafe fn owner(this: This) -> *mut Cache {
    addr_of!((*this).owner).read_unaligned()
}

unsafe fn shared(this: This) -> Shared {
    (*owner(this)).state.clone()
}

unsafe extern "win64" fn inner_add_ref(this: This) -> u32 {
    (*owner(this)).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn inner_release(this: This) -> u32 {
    let object = owner(this);
    let left = (*object).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(object));
    }
    left
}

unsafe extern "win64" fn inner_query(
    this: This,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let Some(iid) = read_guid(iid) else {
        return E_INVALIDARG;
    };
    let object = owner(this);
    if iid == IID_UNKNOWN && !(*object).outer.is_null() {
        inner_add_ref(this);
        out.write_unaligned(addr_of_mut!((*object).inner).cast());
        return S_OK;
    }
    let ptr = match iid {
        IID_UNKNOWN | IID_CACHE | IID_CACHE2 => addr_of_mut!((*object).cache),
        IID_DATA => addr_of_mut!((*object).data),
        IID_CONTROL => addr_of_mut!((*object).control),
        IID_VIEW | IID_VIEW2 => addr_of_mut!((*object).view),
        IID_PERSIST | IID_PERSIST_STORAGE => addr_of_mut!((*object).persist),
        _ => return E_NOINTERFACE,
    };
    add_ref(ptr);
    out.write_unaligned(ptr.cast());
    S_OK
}

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let outer = (*owner(this)).outer;
    if outer.is_null() {
        inner_query(this, iid, out)
    } else {
        com_call_qi(outer, iid, out)
    }
}

unsafe extern "win64" fn add_ref(this: This) -> u32 {
    let outer = (*owner(this)).outer;
    if outer.is_null() {
        inner_add_ref(this)
    } else {
        com_call_add_ref(outer)
    }
}

unsafe extern "win64" fn release(this: This) -> u32 {
    let outer = (*owner(this)).outer;
    if outer.is_null() {
        inner_release(this)
    } else {
        com_call_release(outer)
    }
}

// HGLOBAL and HBITMAP conversion. Parse complete DIB bounds before letting
// GDI inspect any color table or raster data.
fn dword(data: &[u8], offset: usize) -> Fallible<u32> {
    let Some(bytes) = data.get(offset..offset + 4) else {
        return Err(DV_E_STGMEDIUM);
    };
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

struct Dib<'a> {
    bytes: &'a [u8],
    width: i32,
    height: i32,
    pixels: usize,
    colors: usize,
}

impl<'a> Dib<'a> {
    fn parse(bytes: &'a [u8]) -> Fallible<Self> {
        let header = dword(bytes, 0)? as usize;
        if !matches!(header, 40 | 52 | 56 | 108 | 124) || header > bytes.len() {
            return Err(DV_E_STGMEDIUM);
        }
        let width = dword(bytes, 4)? as i32;
        let height = dword(bytes, 8)? as i32;
        let planes = u16::from_le_bytes([bytes[12], bytes[13]]);
        let bpp = u16::from_le_bytes([bytes[14], bytes[15]]);
        let compression = dword(bytes, 16)?;
        if width <= 0
            || height == 0
            || height == i32::MIN
            || planes != 1
            || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
            || !(compression == 0 || compression == 3 && matches!(bpp, 16 | 32))
        {
            return Err(DV_E_STGMEDIUM);
        }
        let colors = dword(bytes, 32)? as usize;
        let colors = match (colors, bpp) {
            (0, 1 | 4 | 8) => 1usize << bpp,
            (n, 1 | 4 | 8) if n > (1usize << bpp) => return Err(DV_E_STGMEDIUM),
            (n, _) if n > u16::MAX as usize => return Err(DV_E_STGMEDIUM),
            _ => colors,
        };
        let masks = if compression == 3 && header == 40 {
            12
        } else {
            0
        };
        let pixels = header + masks + colors * 4;
        let stride = (width as usize * bpp as usize).div_ceil(32) * 4;
        let length = stride
            .checked_mul(height.unsigned_abs() as usize)
            .and_then(|n| n.checked_add(pixels))
            .ok_or(DV_E_STGMEDIUM)?;
        if length > bytes.len() {
            return Err(DV_E_STGMEDIUM);
        }
        Ok(Self {
            bytes,
            width,
            height,
            pixels,
            colors,
        })
    }

    fn extent(&self, round: bool) -> Fallible<[i32; 2]> {
        let x = dword(self.bytes, 24)? as i32;
        let y = dword(self.bytes, 28)? as i32;
        let (scale, dx, dy) = if x != 0 && y != 0 {
            (100_000, x, y)
        } else {
            let dc = gdi32::window_dc(0);
            unsafe {
                (
                    2540,
                    gdi32::GetDeviceCaps(dc, 88),
                    gdi32::GetDeviceCaps(dc, 90),
                )
            }
        };
        let dimension = |value: i32, divisor: i32| -> Fallible<i32> {
            if divisor == 0 {
                return Err(VIEW_E_DRAW);
            }
            let n = i64::from(value) * scale;
            let offset = if round {
                n.signum() * i64::from(divisor).abs() / 2
            } else {
                0
            };
            i32::try_from((n + offset) / i64::from(divisor)).map_err(|_| VIEW_E_DRAW)
        };
        Ok([dimension(self.width, dx)?, dimension(self.height, dy)?])
    }

    unsafe fn bitmap(&self) -> Fallible<usize> {
        let info = self.bytes.as_ptr();
        let bitmap =
            gdi32::CreateDIBitmap(gdi32::window_dc(0), info, 4, info.add(self.pixels), info, 0);
        if bitmap == 0 {
            Err(VIEW_E_DRAW)
        } else {
            Ok(bitmap)
        }
    }
}

pub(super) unsafe fn bitmap_to_dib(handle: usize) -> Fallible<Arc<[u8]>> {
    let mut info = [0u8; 40];
    info[..4].copy_from_slice(&40u32.to_le_bytes());
    if gdi32::GetDIBits(0, handle, 0, 0, null_mut(), info.as_mut_ptr(), 0) == 0 {
        return Err(DV_E_STGMEDIUM);
    }
    let width = dword(&info, 4)?;
    let height = dword(&info, 8)?;
    let size = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(E_OUTOFMEMORY)?;
    if size == 0 || height > i32::MAX as u32 {
        return Err(DV_E_STGMEDIUM);
    }
    // The query can advertise BI_BITFIELDS for 16- and 32-bit sources.
    // Request a canonical 32-bit BI_RGB conversion so GetDIBits writes a
    // 40-byte BITMAPINFOHEADER without appending a bit-mask table.
    info[14..16].copy_from_slice(&32u16.to_le_bytes());
    info[16..20].copy_from_slice(&0u32.to_le_bytes());
    info[20..24].copy_from_slice(&size.to_le_bytes());
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(40 + size as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    bytes.extend_from_slice(&info);
    bytes.resize(40 + size as usize, 0);
    if gdi32::GetDIBits(
        0,
        handle,
        0,
        height,
        bytes.as_mut_ptr().add(40),
        info.as_mut_ptr(),
        0,
    ) != height as i32
    {
        return Err(DV_E_STGMEDIUM);
    }
    Ok(bytes.into())
}

pub(super) unsafe fn read_global(handle: *mut c_void) -> Fallible<Arc<[u8]>> {
    let ptr = GlobalLock(handle).cast::<u8>();
    if ptr.is_null() {
        return Err(DV_E_STGMEDIUM);
    }
    let size = GlobalSize(handle);
    let bytes = if size == 0
        || size > u32::MAX as usize
        || inaccessible(ptr as usize, size, false).is_some()
    {
        Err(DV_E_STGMEDIUM)
    } else {
        Ok(Arc::from(std::slice::from_raw_parts(ptr, size)))
    };
    GlobalUnlock(handle);
    bytes
}

unsafe fn write_global(handle: *mut c_void, bytes: &[u8]) -> Fallible<()> {
    let ptr = GlobalLock(handle).cast::<u8>();
    if ptr.is_null() {
        return Err(DV_E_STGMEDIUM);
    }
    let result = if GlobalSize(handle) < bytes.len() {
        Err(STG_E_MEDIUMFULL)
    } else if inaccessible(ptr as usize, bytes.len(), true).is_some() {
        Err(DV_E_STGMEDIUM)
    } else {
        copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        Ok(())
    };
    GlobalUnlock(handle);
    result
}

unsafe fn new_global(bytes: &[u8]) -> Fallible<*mut c_void> {
    let handle = GlobalAlloc(2, bytes.len());
    if handle.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if let Err(hr) = write_global(handle, bytes) {
        GlobalFree(handle);
        return Err(hr);
    }
    Ok(handle)
}

// IOleCache and IDataObject use the same entries. The cache cookie identifies
// the registration, including when a view request later becomes a DIB.
unsafe extern "win64" fn cache(
    this: This,
    raw: *const FormatEtc,
    flags: u32,
    cookie: *mut u32,
) -> HRESULT {
    if raw.is_null() || !writable(cookie) {
        return E_INVALIDARG;
    }
    cookie.write_unaligned(0);
    let mut format = match owned_format(raw) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    canonical(&mut format);
    let shared = shared(this);
    let mut state = lock(&shared);
    if let Some(entry) = state
        .entries
        .iter()
        .find(|e| matches_format(&e.format, &format))
    {
        cookie.write_unaligned(entry.id);
        return CACHE_S_SAMECACHE;
    }
    if static_format(state.class).is_some() && format.aspect != DVASPECT_ICON {
        return DV_E_FORMATETC;
    }
    let hr = format_status(&format);
    if hr < 0 {
        return hr;
    }
    let id = state.next_id;
    let Some(next) = id.checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    state.entries.push(Entry::new(id, format, flags));
    state.next_id = next;
    state.touch();
    drop(state);
    cookie.write_unaligned(id);
    connect_entry(&shared, id);
    hr
}

unsafe extern "win64" fn uncache(this: This, cookie: u32) -> HRESULT {
    let shared = shared(this);
    let mut state = lock(&shared);
    let Some(index) = state.entries.iter().position(|e| e.id == cookie) else {
        return OLE_E_NOCONNECTION;
    };
    let entry = state.entries.remove(index);
    state.touch();
    drop(state);
    drop(entry);
    S_OK
}

unsafe extern "win64" fn enum_cache(this: This, out: *mut *mut c_void) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let formats = lock(&shared(this)).formats();
    out.write_unaligned(cache_enum(formats));
    S_OK
}

unsafe fn store(
    shared: &Shared,
    cookie: u32,
    mut format: Format,
    medium: Medium,
    transfer: bool,
    notify: bool,
) -> Fallible<()> {
    if medium.tymed == 0 || format.cf == 0 {
        return Err(DV_E_FORMATETC);
    }
    if medium.tymed != format.tymed {
        return Err(DV_E_TYMED);
    }
    if medium.data.is_null()
        || (transfer && !medium.release.is_null() && method(medium.release, 2).is_none())
    {
        return Err(DV_E_STGMEDIUM);
    }
    let payload = match (format.cf, medium.tymed) {
        (CF_BITMAP, TYMED_GDI) => Payload::Bytes(bitmap_to_dib(medium.data as usize)?),
        (_, TYMED_HGLOBAL) => Payload::Bytes(read_global(medium.data)?),
        (CF_METAFILEPICT, TYMED_MFPICT) => Payload::from_picture(medium.data)?,
        (CF_ENHMETAFILE, TYMED_ENHMF) => {
            log::warn!("ole32!CreateDataCache: enhanced metafile storage requires GDI EMF support");
            return Err(E_NOTIMPL);
        }
        _ => return Err(DV_E_TYMED),
    };
    canonical(&mut format);
    let mut state = lock(shared);
    let entry = state
        .entries
        .iter_mut()
        .find(|e| e.id == cookie)
        .ok_or(OLE_E_BLANK)?;
    if entry.format.cf == 0 {
        entry.format.cf = format.cf;
        entry.format.tymed = format.tymed;
    } else if !matches_format(&entry.format, &format) {
        return Err(OLE_E_BLANK);
    }
    let previous = entry.value.replace(Presentation {
        payload,
        _transfer: transfer.then(|| Transferred {
            tymed: medium.tymed,
            data: medium.data as usize,
            release: medium.release as usize,
        }),
    });
    state.touch();
    drop(state);
    drop(previous);
    if notify {
        view_change(shared, format.aspect, format.index);
    }
    Ok(())
}

unsafe fn set_medium(
    shared: &Shared,
    format: *const FormatEtc,
    medium: *const Medium,
    transfer: bool,
) -> Fallible<()> {
    let format = owned_format(format)?;
    let mut key = format.clone();
    canonical(&mut key);
    let id = lock(shared)
        .entries
        .iter()
        .find(|e| matches_format(&e.format, &key))
        .map(|e| e.id)
        .ok_or(OLE_E_BLANK)?;
    store(shared, id, format, read_input(medium)?, transfer, true)
}

unsafe extern "win64" fn cache_set(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
    transfer: BOOL,
) -> HRESULT {
    hresult(set_medium(&shared(this), format, medium, transfer != 0))
}

unsafe extern "win64" fn data_set(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
    transfer: BOOL,
) -> HRESULT {
    let mut cache = null_mut();
    let hr = query(this, &IID_CACHE2, &mut cache);
    if hr < 0 {
        return hr;
    }
    let Some(cache) = ComPtr::from_raw(cache) else {
        return E_NOINTERFACE;
    };
    com_call_slot_raw(
        cache.as_ptr(),
        7,
        &[format as u64, medium as u64, transfer as u64],
    )
    .map_or(E_NOTIMPL, |raw| raw as HRESULT)
}

unsafe fn data_for(this: This, format: *const FormatEtc) -> Fallible<(u32, Payload)> {
    let mut format = owned_format(format)?;
    let tymed = format.tymed;
    canonical(&mut format);
    let shared = shared(this);
    let state = lock(&shared);
    let payload = state
        .entries
        .iter()
        .find(|e| matches_format(&e.format, &format))
        .and_then(Entry::payload)
        .ok_or(OLE_E_BLANK)?;
    Ok((tymed, payload))
}

unsafe extern "win64" fn get_data(
    this: This,
    format: *const FormatEtc,
    out: *mut Medium,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(Medium::default());
    let (tymed, payload) = match data_for(this, format) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let data = match (tymed, payload) {
        (TYMED_HGLOBAL, Payload::Bytes(bytes)) => new_global(&bytes),
        (TYMED_MFPICT, Payload::Wmf { metrics, bits }) => create_metafile_pict(metrics, &bits)
            .map(|handle| handle as *mut c_void)
            .map_err(|_| E_OUTOFMEMORY),
        (TYMED_GDI, Payload::Bytes(bytes)) => Dib::parse(&bytes)
            .and_then(|dib| dib.bitmap())
            .map(|bm| bm as *mut c_void),
        _ => return DV_E_TYMED,
    };
    match data {
        Ok(data) => {
            out.write_unaligned(Medium {
                tymed,
                data,
                release: null_mut(),
            });
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_here(
    this: This,
    format: *const FormatEtc,
    medium: *mut Medium,
) -> HRESULT {
    let medium = match read_input(medium) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    match data_for(this, format) {
        Ok((TYMED_HGLOBAL, Payload::Bytes(bytes))) if medium.tymed == TYMED_HGLOBAL => {
            hresult(write_global(medium.data, &bytes))
        }
        Ok(_) => DV_E_TYMED,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn query_data(this: This, raw: *const FormatEtc) -> HRESULT {
    let mut format = match owned_format(raw) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    canonical(&mut format);
    let shared = shared(this);
    let state = lock(&shared);
    if state
        .entries
        .iter()
        .any(|e| matches_format(&e.format, &format))
    {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn canonical_format(
    _this: This,
    input: *const FormatEtc,
    out: *mut FormatEtc,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let mut format = match owned_format(input) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let original = format.cf;
    canonical(&mut format);
    out.write_unaligned(format.raw(null_mut()));
    if original == format.cf {
        DATA_S_SAMEFORMATETC
    } else {
        S_OK
    }
}

unsafe extern "win64" fn enum_formats(
    this: This,
    direction: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !matches!(direction, 1 | 2) {
        return E_INVALIDARG;
    }
    let formats = lock(&shared(this))
        .formats()
        .into_iter()
        .map(|(format, _, _)| format)
        .filter(|f| f.cf != 0 && matches!(f.tymed, TYMED_HGLOBAL | TYMED_GDI | TYMED_MFPICT))
        .collect();
    out.write_unaligned(new_enumerator(Arc::new(formats), 0));
    S_OK
}

// A cache receives advice from the running object. Its own IDataObject
// advertises no advisory service (the separate view has SetAdvise).
unsafe extern "win64" fn data_advise(
    _this: This,
    _format: *const FormatEtc,
    _flags: u32,
    _sink: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if writable(out) {
        out.write_unaligned(0);
    }
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "win64" fn data_unadvise(_this: This, _cookie: u32) -> HRESULT {
    OLE_E_NOCONNECTION
}

unsafe extern "win64" fn enum_advise(_this: This, out: *mut *mut c_void) -> HRESULT {
    if writable(out) {
        out.write_unaligned(null_mut());
    }
    OLE_E_ADVISENOTSUPPORTED
}

unsafe fn fetch(shared: &Shared, source: *mut c_void, id: u32, mut format: Format) -> bool {
    let view = format.cf == 0;
    let original = (format.cf, format.tymed);
    let bitmap = (CF_BITMAP, TYMED_GDI);
    let candidates = [
        (CF_METAFILEPICT, TYMED_MFPICT),
        (CF_DIB, TYMED_HGLOBAL),
        bitmap,
    ];
    let options = if view {
        &candidates[..]
    } else if original == candidates[1] {
        &candidates[1..]
    } else {
        std::slice::from_ref(&original)
    };
    for &(cf, tymed) in options {
        if !matches!(tymed, TYMED_GDI | TYMED_HGLOBAL | TYMED_MFPICT) {
            continue;
        }
        format.cf = cf;
        format.tymed = tymed;
        let raw = caller_format(&mut format);
        let mut query = raw;
        if view
            && (method(source, 5).is_none()
                || !com_call_slot_raw(source, 5, &[addr_of_mut!(query) as u64])
                    .is_some_and(|v| v as HRESULT == S_OK))
        {
            continue;
        }
        let Ok(mut medium) = request_medium(source, &raw) else {
            continue;
        };
        if store(shared, id, format.clone(), medium, true, false).is_ok() {
            return true;
        }
        ReleaseStgMedium(addr_of_mut!(medium).cast());
    }
    false
}

unsafe fn update(shared: &Shared, source: *mut c_void, mode: u32) -> HRESULT {
    let (length, work) = {
        let state = lock(shared);
        let work: Vec<_> = state
            .entries
            .iter()
            .filter(|e| e.eligible(mode))
            .map(|e| (e.id, e.format.clone()))
            .collect();
        (state.entries.len(), work)
    };
    if work.is_empty() {
        return S_OK;
    }
    if method(source, 3).is_none() {
        return E_INVALIDARG;
    }
    // Wine counts deliberately skipped entries as complete.
    let mut done = work.len() < length;
    for (id, format) in work {
        done |= fetch(shared, source, id, format);
    }
    if done {
        S_OK
    } else {
        CACHE_E_NOCACHE_UPDATED
    }
}

unsafe extern "win64" fn init_cache(this: This, source: *mut c_void) -> HRESULT {
    update(&shared(this), source, UPDFCACHE_ALLBUTNODATACACHE)
}

unsafe extern "win64" fn update_cache(
    this: This,
    source: *mut c_void,
    mode: u32,
    _reserved: *mut c_void,
) -> HRESULT {
    let shared = shared(this);
    // A container may omit pDataObject and ask the handler to refresh from
    // its current IOleCacheControl::OnRun source. Hold it across callbacks.
    let running = if source.is_null() {
        lock(&shared).running.clone()
    } else {
        None
    };
    let data = running.as_ref().map_or(source, |r| r.source.as_ptr());
    update(&shared, data, mode)
}

unsafe extern "win64" fn discard(this: This, option: u32) -> HRESULT {
    if !matches!(option, DISCARDCACHE_SAVEIFDIRTY | DISCARDCACHE_NOSAVE) {
        return E_INVALIDARG;
    }
    let shared = shared(this);
    if option == DISCARDCACHE_SAVEIFDIRTY {
        let storage = {
            let state = lock(&shared);
            if state.dirty {
                let Some(storage) = state.storage.clone() else {
                    return E_FAIL;
                };
                Some(storage)
            } else {
                None
            }
        };
        if let Some(storage) = storage {
            if let Err(hr) = save_to(&shared, storage.as_ptr(), true) {
                return hr;
            }
        }
    }
    let old: Vec<_> = lock(&shared)
        .entries
        .iter_mut()
        .filter_map(|e| e.value.take())
        .collect();
    drop(old);
    S_OK
}

// IOleCacheControl. The source owns an IAdviseSink reference while connected.
// Its Weak state reference prevents a cycle and makes a late callback harmless.
struct Running {
    source: ComPtr,
    sink: ComPtr,
}

struct Subscription {
    running: Arc<Running>,
    cookie: u32,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            com_call_slot_raw(self.running.source.as_ptr(), 10, &[self.cookie as u64]);
        }
    }
}

unsafe fn connect_entry(shared: &Shared, id: u32) {
    let (running, mut format, flags) = {
        let state = lock(shared);
        let Some(running) = state.running.clone() else {
            return;
        };
        let Some(entry) = state.entries.iter().find(|e| e.id == id) else {
            return;
        };
        if entry.subscription.is_some() || entry.flags & ADVF_NODATA != 0 {
            return;
        }
        // ADVFCACHE_NOHANDLER, FORCEBUILTIN and ONSAVE belong to the cache.
        (
            running,
            entry.format.clone(),
            entry.flags & !(8 | 16 | ADVFCACHE_ONSAVE),
        )
    };
    let mut raw = caller_format(&mut format);
    let mut cookie = 0u32;
    let hr = com_call_slot_raw(
        running.source.as_ptr(),
        9,
        &[
            addr_of_mut!(raw) as u64,
            flags as u64,
            running.sink.as_usize() as u64,
            addr_of_mut!(cookie) as u64,
        ],
    );
    if !hr.is_some_and(|v| (v as HRESULT) >= 0) || cookie == 0 {
        return;
    }

    // DAdvise may synchronously deliver ADVF_PRIMEFIRST, which may uncache
    // this entry or stop this object. Undo an orphaned connection below.
    let mut pending = Some(Subscription {
        running: running.clone(),
        cookie,
    });
    let mut state = lock(shared);
    if state
        .running
        .as_ref()
        .is_some_and(|r| Arc::ptr_eq(r, &running))
    {
        if let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| e.id == id && e.subscription.is_none())
        {
            entry.subscription = pending.take();
        }
    }
    drop(state);
    drop(pending);
}

fn disconnect(shared: &Shared) {
    let mut state = lock(shared);
    let running = state.running.take();
    let subscriptions: Vec<_> = state
        .entries
        .iter_mut()
        .filter_map(|e| e.subscription.take())
        .collect();
    drop(state);
    drop(subscriptions);
    drop(running);
}

type Listener = ComObj<Weak<Mutex<State>>>;

unsafe fn active_listener(this: *mut Listener) -> Option<Shared> {
    let shared = (*this).inner.upgrade()?;
    let active = lock(&shared)
        .running
        .as_ref()
        .is_some_and(|r| r.sink.as_ptr() == this.cast());
    active.then_some(shared)
}

unsafe extern "win64" fn listener_qi(
    this: *mut Listener,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ADVISE_SINK])
}

unsafe extern "win64" fn on_data(
    this: *mut Listener,
    format: *const FormatEtc,
    medium: *mut Medium,
) {
    if let Some(shared) = active_listener(this) {
        if let Err(hr) = set_medium(&shared, format, medium, false) {
            log::warn!(
                "ole32!DataCache OnDataChange could not cache the supplied medium ({hr:#x})"
            );
        }
    }
}

unsafe extern "win64" fn on_view(this: *mut Listener, aspect: u32, index: i32) {
    if let Some(shared) = active_listener(this) {
        view_change(&shared, aspect, index);
    }
}

unsafe extern "win64" fn on_rename(_this: *mut Listener, _name: *mut c_void) {
    // DAdvise never transfers a moniker to the data cache.
    log::debug!("ole32!DataCache ignored an object rename on an IDataObject subscription");
}

unsafe extern "win64" fn on_save(this: *mut Listener) {
    if let Some(shared) = active_listener(this) {
        let running = lock(&shared).running.clone();
        if let Some(running) = running {
            update(&shared, running.source.as_ptr(), UPDFCACHE_ONSAVECACHE);
        }
    }
}

unsafe extern "win64" fn on_close(this: *mut Listener) {
    if let Some(shared) = active_listener(this) {
        disconnect(&shared);
    }
}

unsafe extern "win64" fn on_run(this: This, source: *mut c_void) -> HRESULT {
    let shared = shared(this);
    if lock(&shared).running.is_some() {
        return S_OK;
    }
    if source == addr_of_mut!((*owner(this)).data).cast()
        || [1, 2, 9, 10].iter().any(|&n| method(source, n).is_none())
    {
        return E_INVALIDARG;
    }
    let Some(source) = ComPtr::retain(source) else {
        return E_INVALIDARG;
    };
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            listener_qi as *const () as usize,
            com_add_ref::<Weak<Mutex<State>>> as *const () as usize,
            com_release::<Weak<Mutex<State>>> as *const () as usize,
            on_data as *const () as usize,
            on_view as *const () as usize,
            on_rename as *const () as usize,
            on_save as *const () as usize,
            on_close as *const () as usize,
        ]
    });
    let listener = Listener::new(table, Arc::downgrade(&shared));
    let Some(sink) = ComPtr::from_raw(listener.cast()) else {
        return E_OUTOFMEMORY;
    };
    let mut state = lock(&shared);
    if state.running.is_some() {
        return S_OK;
    }
    state.running = Some(Arc::new(Running { source, sink }));
    let ids: Vec<_> = state.entries.iter().map(|entry| entry.id).collect();
    drop(state);
    for id in ids {
        connect_entry(&shared, id);
    }
    S_OK
}

unsafe extern "win64" fn on_stop(this: This) -> HRESULT {
    disconnect(&shared(this));
    S_OK
}

// IViewObject2. A freeze pins the current raster rather than the original
// STGMEDIUM. The last matching Unfreeze delivers any deferred notification.
unsafe fn view_change(shared: &Shared, aspect: u32, index: i32) {
    let mut state = lock(shared);
    let mut deferred = false;
    for frozen in state
        .frozen
        .iter_mut()
        .filter(|v| v.aspect == aspect && v.index == index)
    {
        frozen.changed = true;
        deferred = true;
    }
    if deferred {
        return;
    }
    let Some(view) = state.view.clone().filter(|s| s.aspects & aspect != 0) else {
        return;
    };
    if view.flags & ADVF_ONLYONCE != 0 {
        state.view = None;
    }
    drop(state);
    com_call_slot_raw(
        view.listener.as_ptr(),
        4,
        &[aspect as u64, index as u32 as u64],
    );
}

unsafe extern "win64" fn set_advise(
    this: This,
    aspects: u32,
    flags: u32,
    sink: *mut c_void,
) -> HRESULT {
    let shared = shared(this);
    let replacement = if sink.is_null() {
        None
    } else {
        if [1, 2, 4].iter().any(|&slot| method(sink, slot).is_none()) {
            return E_INVALIDARG;
        }
        let Some(listener) = ComPtr::retain(sink) else {
            return E_INVALIDARG;
        };
        Some(ViewSink {
            listener: Arc::new(listener),
            aspects,
            flags,
        })
    };
    let previous = std::mem::replace(&mut lock(&shared).view, replacement);
    drop(previous);
    if !sink.is_null() && flags & ADVF_PRIMEFIRST != 0 {
        view_change(&shared, aspects, -1);
    }
    S_OK
}

unsafe extern "win64" fn get_advise(
    this: This,
    aspects: *mut u32,
    flags: *mut u32,
    sink: *mut *mut c_void,
) -> HRESULT {
    if (!aspects.is_null() && !writable(aspects))
        || (!flags.is_null() && !writable(flags))
        || (!sink.is_null() && !writable(sink))
    {
        return E_POINTER;
    }
    let view = lock(&shared(this)).view.clone();
    if !aspects.is_null() {
        aspects.write_unaligned(view.as_ref().map_or(0, |s| s.aspects));
    }
    if !flags.is_null() {
        flags.write_unaligned(view.as_ref().map_or(0, |s| s.flags));
    }
    if !sink.is_null() {
        let pointer = view.as_ref().map_or(null_mut(), |s| s.listener.as_ptr());
        if !pointer.is_null() {
            com_call_add_ref(pointer);
        }
        sink.write_unaligned(pointer);
    }
    S_OK
}

unsafe extern "win64" fn freeze(
    this: This,
    aspect: u32,
    index: i32,
    _reserved: *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    let shared = shared(this);
    let mut state = lock(&shared);
    let payload = match state.picture(aspect, index) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let token = state.next_token;
    let Some(next) = token.checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    state.next_token = next;
    let changed = state
        .frozen
        .iter()
        .any(|v| v.aspect == aspect && v.index == index && v.changed);
    state.frozen.push(Frozen {
        token,
        aspect,
        index,
        payload,
        changed,
    });
    out.write_unaligned(token);
    S_OK
}

unsafe extern "win64" fn unfreeze(this: This, token: u32) -> HRESULT {
    let shared = shared(this);
    let mut state = lock(&shared);
    let Some(pos) = state.frozen.iter().position(|v| v.token == token) else {
        return OLE_E_NOCONNECTION;
    };
    let frozen = state.frozen.remove(pos);
    drop(state);
    if frozen.changed {
        view_change(&shared, frozen.aspect, frozen.index);
    }
    S_OK
}

unsafe extern "win64" fn extent(
    this: This,
    aspect: u32,
    index: i32,
    _target: *const u8,
    out: *mut [i32; 2],
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned([0, 0]);
    let payload = match lock(&shared(this)).picture(aspect, index) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    match payload.extent(false) {
        Ok(size) => {
            out.write_unaligned(size);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn color_set(
    this: This,
    aspect: u32,
    index: i32,
    _reserved: *mut c_void,
    _target: *const u8,
    _dc: usize,
    out: *mut *mut u8,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let payload = match lock(&shared(this)).picture(aspect, index) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let Payload::Bytes(bytes) = payload else {
        return S_FALSE;
    };
    let dib = match Dib::parse(&bytes) {
        Ok(dib) => dib,
        Err(hr) => return hr,
    };
    if dib.colors == 0 {
        return S_FALSE;
    }
    let palette = CoTaskMemAlloc(4 + 4 * dib.colors).cast::<u8>();
    if palette.is_null() {
        return E_OUTOFMEMORY;
    }
    palette.cast::<u16>().write_unaligned(0x0300);
    palette
        .add(2)
        .cast::<u16>()
        .write_unaligned(dib.colors as u16);
    let start = dib.pixels - 4 * dib.colors;
    for (i, bgra) in bytes[start..dib.pixels].chunks_exact(4).enumerate() {
        palette
            .add(4 + i * 4)
            .cast::<[u8; 4]>()
            .write_unaligned([bgra[2], bgra[1], bgra[0], 0]);
    }
    out.write_unaligned(palette);
    S_OK
}

// The recorded mapping applies only to the picture. Save the complete DC
// because a WMF may change drawing state beyond its coordinate transforms.
unsafe fn draw_wmf(
    dc: usize,
    bounds: RECT,
    width: i32,
    height: i32,
    [mode, x, y]: [i32; 3],
    bits: &[u8],
) -> HRESULT {
    let Ok(length) = u32::try_from(bits.len()) else {
        return VIEW_E_DRAW;
    };
    let file = gdi32::SetMetaFileBitsEx(length, bits.as_ptr());
    if file == 0 {
        return VIEW_E_DRAW;
    }
    let saved = gdi32::SaveDC(dc);
    let ok = saved != 0
        && gdi32::SetMapMode(dc, mode) != 0
        && gdi32::SetWindowExtEx(dc, x, y, null_mut()) != 0
        && gdi32::SetViewportExtEx(dc, width, height, null_mut()) != 0
        && gdi32::SetViewportOrgEx(dc, bounds.left, bounds.top, null_mut()) != 0
        && gdi32::PlayMetaFile(dc, file) != 0;
    let restored = saved != 0 && gdi32::RestoreDC(dc, saved) != 0;
    gdi32::DeleteMetaFile(file);
    if ok && restored {
        S_OK
    } else {
        VIEW_E_DRAW
    }
}

unsafe extern "win64" fn draw(
    this: This,
    aspect: u32,
    index: i32,
    _aspect_data: *mut c_void,
    _device: *const u8,
    _target: usize,
    dc: usize,
    bounds: *const RECT,
    _window: *const RECT,
    keep_going: usize,
    context: usize,
) -> HRESULT {
    let bounds = match read_input(bounds) {
        Ok(rect) => rect,
        Err(hr) => return hr,
    };
    let (Some(w), Some(h)) = (
        bounds.right.checked_sub(bounds.left),
        bounds.bottom.checked_sub(bounds.top),
    ) else {
        return E_INVALIDARG;
    };
    let payload = match lock(&shared(this)).picture(aspect, index) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    if keep_going != 0 {
        if crate::misc::combase::interface::validate_function(keep_going).is_err() {
            return E_INVALIDARG;
        }
        if crate::call_guest8(keep_going, context as u64, 0, 0, 0, 0, 0, 0, 0) as BOOL == 0 {
            return E_ABORT;
        }
    }
    let bytes = match payload {
        Payload::Bytes(bytes) => bytes,
        Payload::Wmf { metrics, bits } => return draw_wmf(dc, bounds, w, h, metrics, &bits),
    };
    let dib = match Dib::parse(&bytes) {
        Ok(dib) => dib,
        Err(_) => return VIEW_E_DRAW,
    };
    let bitmap = match dib.bitmap() {
        Ok(bm) => bm,
        Err(hr) => return hr,
    };
    let src = gdi32::CreateCompatibleDC(dc);
    if src == 0 {
        gdi32::DeleteObject(bitmap);
        return VIEW_E_DRAW;
    }
    let previous = gdi32::SelectObject(src, bitmap);
    let ok = previous != 0
        && gdi32::StretchBlt(
            dc,
            bounds.left,
            bounds.top,
            w,
            h,
            src,
            0,
            0,
            dib.width,
            dib.height.abs(),
            0x00cc_0020,
        ) != 0;
    if previous != 0 {
        gdi32::SelectObject(src, previous);
    }
    gdi32::DeleteDC(src);
    gdi32::DeleteObject(bitmap);
    if ok {
        S_OK
    } else {
        VIEW_E_DRAW
    }
}

// IPersistStorage. Static DIBs use a BMP file in CONTENTS. Other presentations
// use the standard OlePresNNN stream with a variable clipboard format and
// DVTARGETDEVICE followed by aspect, index, flags, extents and payload size.
struct Frame {
    format: Format,
    flags: u32,
    payload: Option<Payload>,
}

fn presentation_stream(index: usize) -> String {
    format!("\u{2}OlePres{index:03}")
}

pub(super) unsafe fn read_stream(storage: *mut c_void, name: &str) -> Fallible<Option<Vec<u8>>> {
    let stream = match storage_stream(storage, name, 0, false) {
        Ok(s) => s,
        Err(STG_E_FILENOTFOUND) => return Ok(None),
        Err(hr) => return Err(hr),
    };
    let mut stat = coml2::STATSTG::default();
    let hr = com_call_slot_raw(stream.as_ptr(), 12, &[addr_of_mut!(stat) as u64, 1])
        .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let size = u32::try_from(stat.cb_size).map_err(|_| STG_E_MEDIUMFULL)? as usize;
    let mut bytes = Vec::new();
    // Read in bounded pieces. A short or dishonest stream should not cause
    // a large allocation based only on the size reported by Stat.
    while bytes.len() < size {
        let old = bytes.len();
        let count = (size - old).min(65536);
        bytes.try_reserve(count).map_err(|_| E_OUTOFMEMORY)?;
        bytes.resize(old + count, 0);
        read_exact(&stream, &mut bytes[old..])?;
    }
    Ok(Some(bytes))
}

// Aldus placeable WMF header. The checksum is the XOR of the previous ten
// words. Wine uses 576 units/inch with truncation in both directions.
const PLACEABLE_KEY: u32 = 0x9ac6_cdd7;
const MM_ANISOTROPIC: i32 = 8;

fn placeable_checksum(header: &[u8]) -> u16 {
    header[..20].chunks_exact(2).fold(0, |checksum, pair| {
        checksum ^ u16::from_le_bytes([pair[0], pair[1]])
    })
}

fn placeable_header([x, y]: [i32; 2]) -> Fallible<[u8; 22]> {
    const UNITS: u16 = 576;
    let scale = |value| {
        i16::try_from(i64::from(value) * i64::from(UNITS) / 2540).map_err(|_| DV_E_STGMEDIUM)
    };
    let mut header = [0u8; 22];
    header[..4].copy_from_slice(&PLACEABLE_KEY.to_le_bytes());
    header[10..12].copy_from_slice(&scale(x)?.to_le_bytes());
    header[12..14].copy_from_slice(&scale(y)?.to_le_bytes());
    header[14..16].copy_from_slice(&UNITS.to_le_bytes());
    let checksum = placeable_checksum(&header);
    header[20..22].copy_from_slice(&checksum.to_le_bytes());
    Ok(header)
}

fn parse_placeable(bytes: &[u8]) -> Fallible<Option<Payload>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let bits = bytes.get(22..).ok_or(STG_E_READFAULT)?;
    let word = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let units = i32::from(word(14));
    if units == 0 || dword(bytes, 0)? != PLACEABLE_KEY || word(20) != placeable_checksum(bytes) {
        return Err(STG_E_READFAULT);
    }
    let scale = |i| (i32::from(word(i + 4) as i16) - i32::from(word(i) as i16)) * 2540 / units;
    Ok(Some(Payload::from_wmf(bits, scale(6), scale(8))?))
}

unsafe fn serialize(frame: &Frame, contents: bool) -> Fallible<Vec<u8>> {
    let payload = frame.payload.as_ref();
    let bytes = payload.map(Payload::bytes).unwrap_or_default();
    let size = u32::try_from(bytes.len()).map_err(|_| STG_E_MEDIUMFULL)?;
    let format = &frame.format;
    if format.tymed == TYMED_ENHMF {
        log::warn!("ole32!DataCache cannot serialize an enhanced metafile presentation");
        return Err(E_NOTIMPL);
    }
    let mut packet = Vec::new();
    if contents && format.cf == CF_METAFILEPICT {
        if let Some(payload) = payload {
            packet.extend_from_slice(&placeable_header(payload.extent(false)?)?);
        }
    } else if contents {
        if format.cf != CF_DIB {
            return Err(DV_E_CLIPFORMAT);
        }
        if bytes.is_empty() {
            return Ok(packet);
        }
        let dib = Dib::parse(bytes)?;
        packet.extend_from_slice(b"BM");
        packet.extend_from_slice(&size.checked_add(14).ok_or(STG_E_MEDIUMFULL)?.to_le_bytes());
        packet.extend_from_slice(&[0; 4]);
        packet.extend_from_slice(&(dib.pixels as u32 + 14).to_le_bytes());
    } else {
        match format.cf {
            0 => packet.extend_from_slice(&0u32.to_le_bytes()),
            1..=0xbfff => {
                packet.extend_from_slice(&u32::MAX.to_le_bytes());
                packet.extend_from_slice(&u32::from(format.cf).to_le_bytes());
            }
            cf => {
                let mut name = [0u8; 256];
                let n = GetClipboardFormatNameA(cf as u32, name.as_mut_ptr(), 256);
                if !(1..256).contains(&n) {
                    return Err(DV_E_CLIPFORMAT);
                }
                packet.extend_from_slice(&(n as u32 + 1).to_le_bytes());
                packet.extend_from_slice(&name[..=n as usize]);
            }
        }
        // MS-OLEDS 2.3.4 stores an ANSI TargetDevice without its in-memory
        // tdSize. The empty representation is just a count of four.
        packet.extend_from_slice(&encode_target(&format.target)?);
        packet.extend_from_slice(&format.aspect.to_le_bytes());
        packet.extend_from_slice(&format.index.to_le_bytes());
        packet.extend_from_slice(&frame.flags.to_le_bytes());
        if format.cf == 0 {
            return Ok(packet);
        }
        let [x, y] = match (format.cf, payload) {
            (CF_DIB | CF_METAFILEPICT, Some(value)) => value.extent(true)?,
            _ => [0, 0],
        };
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.extend_from_slice(&x.to_le_bytes());
        packet.extend_from_slice(&y.to_le_bytes());
        packet.extend_from_slice(&size.to_le_bytes());
    }
    packet.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    packet.extend_from_slice(bytes);
    Ok(packet)
}

fn parse_contents(bytes: &[u8]) -> Fallible<Option<Arc<[u8]>>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() < 14 || &bytes[..2] != b"BM" {
        return Err(STG_E_READFAULT);
    }
    let end = match dword(bytes, 2)? as usize {
        0 => bytes.len(),
        n => n,
    };
    let body = bytes.get(14..end).ok_or(STG_E_READFAULT)?;
    let dib = Dib::parse(body)?;
    let offset = dword(bytes, 10)? as usize;
    if offset == 0 || offset == 14 + dib.pixels {
        return Ok(Some(Arc::from(body)));
    }
    if offset < 14 + dib.pixels || offset > end {
        return Err(STG_E_READFAULT);
    }
    let mut packed = body[..dib.pixels].to_vec();
    packed.extend_from_slice(&bytes[offset..end]);
    Dib::parse(&packed)?;
    Ok(Some(packed.into()))
}

unsafe fn parse_presentation(bytes: &[u8]) -> Fallible<Frame> {
    let (cf, start) = match dword(bytes, 0)? {
        0 => (0u16, 4usize),
        u32::MAX => (
            u16::try_from(dword(bytes, 4)?).map_err(|_| DV_E_CLIPFORMAT)?,
            8,
        ),
        length @ 1..=256 => {
            let name = bytes.get(4..4 + length as usize).ok_or(STG_E_READFAULT)?;
            if name.last() != Some(&0) || name[..name.len() - 1].contains(&0) {
                return Err(DV_E_CLIPFORMAT);
            }
            let cf = RegisterClipboardFormatA(name.as_ptr()) as u16;
            if cf == 0 {
                return Err(DV_E_CLIPFORMAT);
            }
            (cf, 4 + length as usize)
        }
        _ => return Err(DV_E_CLIPFORMAT),
    };
    if cf == CF_ENHMETAFILE {
        log::warn!("ole32!DataCache cannot load an enhanced metafile presentation");
        return Err(E_NOTIMPL);
    }
    let (target, consumed) = decode_target(bytes.get(start..).ok_or(STG_E_READFAULT)?)?;
    let fields = start + consumed;
    let format = Format {
        cf,
        target,
        aspect: dword(bytes, fields)?,
        index: dword(bytes, fields + 4)? as i32,
        tymed: match cf {
            0 => 0,
            CF_METAFILEPICT => TYMED_MFPICT,
            _ => TYMED_HGLOBAL,
        },
    };
    let flags = dword(bytes, fields + 8)?;
    let payload = if cf == 0 {
        None
    } else {
        let n = dword(bytes, fields + 24)? as usize;
        let data = bytes
            .get(fields + 28..fields + 28 + n)
            .ok_or(STG_E_READFAULT)?;
        if cf == CF_DIB && n > 0 {
            Dib::parse(data)?;
        }
        if n == 0 {
            None
        } else if cf == CF_METAFILEPICT {
            let x = dword(bytes, fields + 16)? as i32;
            let y = dword(bytes, fields + 20)? as i32;
            Some(Payload::from_wmf(data, x, y)?)
        } else {
            Some(Payload::Bytes(Arc::from(data)))
        }
    };
    Ok(Frame {
        format,
        flags,
        payload,
    })
}

unsafe fn storage_class(storage: *mut c_void) -> Fallible<(Guid, Arc<ComPtr>)> {
    if [1, 2, 17].iter().any(|&n| method(storage, n).is_none()) {
        return Err(E_INVALIDARG);
    }
    let retained = ComPtr::retain(storage).ok_or(E_POINTER)?;
    let mut class = Guid::default();
    let hr = coml2::ReadClassStg(storage, &mut class);
    if hr < 0 {
        return Err(hr);
    }
    Ok((class, Arc::new(retained)))
}

unsafe extern "win64" fn get_class(this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(lock(&shared(this)).class);
    S_OK
}

unsafe extern "win64" fn dirty(this: This) -> HRESULT {
    if lock(&shared(this)).dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn init_new(this: This, storage: *mut c_void) -> HRESULT {
    let shared = shared(this);
    if lock(&shared).storage.is_some() {
        return CO_E_ALREADYINITIALIZED;
    }
    let (class, retained) = match storage_class(storage) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = lock(&shared);
    if state.storage.is_some() {
        return CO_E_ALREADYINITIALIZED;
    }
    if state.class != class {
        if state.entries.first().is_some_and(|e| e.id == 1) {
            let Some(next) = state.next_id.checked_add(1) else {
                return E_OUTOFMEMORY;
            };
            let mut old = state.entries.remove(0);
            old.id = state.next_id;
            state.next_id = next;
            state.entries.push(old);
        }
        if let Some(format) = static_format(class) {
            state.entries.insert(0, Entry::new(1, format, 0));
        }
    }
    state.storage = Some(retained);
    state.class = class;
    state.touch();
    S_OK
}

unsafe fn load_from(shared: &Shared, storage: *mut c_void) -> Fallible<()> {
    let (revision, mut next) = {
        let s = lock(shared);
        (s.revision, s.next_id)
    };
    let (class, retained) = storage_class(storage)?;
    let mut entries = Vec::new();
    let mut start = 0usize;
    if let Some(fmt) = static_format(class) {
        let mut automatic = Entry::new(1, fmt, 0);
        if let Some(contents) = read_stream(storage, "CONTENTS")? {
            automatic.saved = match class {
                CLSID_DIB => parse_contents(&contents)?.map(Payload::Bytes),
                CLSID_METAFILE => parse_placeable(&contents)?,
                _ => {
                    log::warn!("ole32!DataCache cannot import enhanced metafile CONTENTS");
                    return Err(E_NOTIMPL);
                }
            };
            start = 1;
        }
        entries.push(automatic);
    }
    let mut count = start;
    for i in start..1000 {
        let Some(bytes) = read_stream(storage, &presentation_stream(i))? else {
            break;
        };
        let frame = parse_presentation(&bytes)?;
        count = i + 1;
        if let Some(existing) = entries
            .iter_mut()
            .find(|e| matches_format(&e.format, &frame.format))
        {
            existing.saved = frame.payload;
            existing.flags = frame.flags;
        } else {
            let mut entry = Entry::new(next, frame.format, frame.flags);
            entry.saved = frame.payload;
            entries.push(entry);
            next = next.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        }
    }
    // Parse first. An unreadable stream cannot silently wipe the old cache.
    let mut state = lock(shared);
    if state.revision != revision {
        return Err(E_FAIL);
    }
    let previous = std::mem::replace(&mut state.entries, entries);
    let old_storage = state.storage.replace(retained);
    state.class = class;
    state.next_id = next;
    state.saved_count = count;
    state.revision = revision.wrapping_add(1);
    state.dirty = false;
    let ids: Vec<_> = state.entries.iter().map(|e| e.id).collect();
    drop(state);
    drop(previous);
    drop(old_storage);
    for id in ids {
        connect_entry(shared, id);
    }
    Ok(())
}

unsafe fn save_to(shared: &Shared, storage: *mut c_void, same: bool) -> Fallible<()> {
    if storage.is_null() || method(storage, 3).is_none() {
        return Err(E_INVALIDARG);
    }
    let (revision, previous, frames) = {
        let state = lock(shared);
        let frames: Vec<_> = state
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.id == 1,
                    Frame {
                        format: entry.format.clone(),
                        flags: entry.flags,
                        payload: entry.payload(),
                    },
                )
            })
            .collect();
        (state.revision, state.saved_count, frames)
    };
    // OlePres suffixes are three decimal digits. Never wrap over an existing
    // stream, or start replacing streams before all local encodings succeed.
    if frames.len() > 1000 {
        return Err(STG_E_MEDIUMFULL);
    }
    let mut packets = Vec::new();
    for (i, (contents, frame)) in frames.iter().enumerate() {
        let name = if *contents {
            "CONTENTS".to_string()
        } else {
            presentation_stream(i)
        };
        packets.push((name, serialize(frame, *contents)?));
    }
    for (name, bytes) in packets {
        let stream = storage_stream(storage, &name, 0x1002, true)?;
        if !bytes.is_empty() {
            write_exact(&stream, &bytes)?;
        }
    }
    if same {
        // Retire only stream numbers previously loaded or saved by this cache.
        for i in frames.len()..previous {
            let name = crate::strings::to_wide_z(&presentation_stream(i));
            let hr = com_call_slot_raw(storage, 12, &[name.as_ptr() as u64]).ok_or(E_NOTIMPL)?
                as HRESULT;
            if hr < 0 && hr != STG_E_FILENOTFOUND {
                return Err(hr);
            }
        }
        let mut state = lock(shared);
        if state.revision != revision {
            return Err(E_FAIL);
        }
        state.saved_count = frames.len();
        state.dirty = false;
        if state.storage.is_some() {
            for (entry, (_, frame)) in state.entries.iter_mut().zip(frames) {
                entry.saved = frame.payload;
            }
        }
    }
    Ok(())
}

unsafe extern "win64" fn load(this: This, storage: *mut c_void) -> HRESULT {
    hresult(load_from(&shared(this), storage))
}

unsafe extern "win64" fn save(this: This, storage: *mut c_void, same: BOOL) -> HRESULT {
    hresult(save_to(&shared(this), storage, same != 0))
}

unsafe extern "win64" fn save_completed(this: This, storage: *mut c_void) -> HRESULT {
    if storage.is_null() {
        S_OK
    } else {
        load(this, storage)
    }
}

unsafe extern "win64" fn hands_off(this: This) -> HRESULT {
    let shared = shared(this);
    let mut state = lock(&shared);
    let previous = state.storage.take();
    for entry in &mut state.entries {
        if entry.value.is_none() {
            entry.value = entry.saved.take().map(|payload| Presentation {
                payload,
                _transfer: None,
            });
        }
        entry.saved = None;
    }
    state.saved_count = 0;
    state.revision = state.revision.wrapping_add(1);
    drop(state);
    drop(previous);
    S_OK
}

// Stable registered Win64 vtables. Only the first table bypasses the outer
// unknown when an embedding object aggregates this cache.
fn new_cache(class: Guid, outer: *mut c_void) -> *mut Cache {
    static UNKNOWN: OnceLock<[usize; 3]> = OnceLock::new();
    static CACHE: OnceLock<[usize; 10]> = OnceLock::new();
    static DATA: OnceLock<[usize; 12]> = OnceLock::new();
    static CONTROL: OnceLock<[usize; 5]> = OnceLock::new();
    static VIEW: OnceLock<[usize; 10]> = OnceLock::new();
    static PERSIST: OnceLock<[usize; 10]> = OnceLock::new();

    macro_rules! iface {
        ($table:ident, $($method:ident),+ $(,)?) => {{
            let table = register_vtable_once(&$table, || [ $($method as *const () as usize),+ ]);
            Interface { table, owner: null_mut() }
        }};
    }
    let object = Box::new(Cache {
        refs: AtomicU32::new(1),
        outer,
        inner: iface!(UNKNOWN, inner_query, inner_add_ref, inner_release),
        cache: iface!(
            CACHE,
            query,
            add_ref,
            release,
            cache,
            uncache,
            enum_cache,
            init_cache,
            cache_set,
            update_cache,
            discard
        ),
        data: iface!(
            DATA,
            query,
            add_ref,
            release,
            get_data,
            get_here,
            query_data,
            canonical_format,
            data_set,
            enum_formats,
            data_advise,
            data_unadvise,
            enum_advise
        ),
        control: iface!(CONTROL, query, add_ref, release, on_run, on_stop),
        view: iface!(
            VIEW, query, add_ref, release, draw, color_set, freeze, unfreeze, set_advise,
            get_advise, extent
        ),
        persist: iface!(
            PERSIST,
            query,
            add_ref,
            release,
            get_class,
            dirty,
            init_new,
            load,
            save,
            save_completed,
            hands_off
        ),
        state: Arc::new(Mutex::new(State::new(class))),
    });
    let ptr = Box::into_raw(object);
    // Publish the interfaces only after all back-pointers are initialized.
    unsafe {
        (*ptr).inner.owner = ptr;
        (*ptr).cache.owner = ptr;
        (*ptr).data.owner = ptr;
        (*ptr).control.owner = ptr;
        (*ptr).view.owner = ptr;
        (*ptr).persist.owner = ptr;
    }
    ptr
}

pub unsafe extern "win64" fn CreateDataCache(
    outer: *mut c_void,
    class: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let (Ok(class), Ok(requested)) = (read_input(class), read_input(iid)) else {
        return E_INVALIDARG;
    };
    if !outer.is_null() && requested != IID_UNKNOWN {
        return E_INVALIDARG;
    }
    let object = new_cache(class, outer);
    let inner = addr_of_mut!((*object).inner);
    let hr = inner_query(inner, &requested, out);
    inner_release(inner);
    hr
}

const IID_OLE_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
const OLERENDER_FORMAT: u32 = 2;

fn succeeded(hr: HRESULT) -> Fallible<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn ole_call(object: &ComPtr, slot: usize, args: &[u64]) -> Fallible<()> {
    method(object.as_ptr(), slot).ok_or(E_NOINTERFACE)?;
    let hr = com_call_slot_raw(object.as_ptr(), slot, args).ok_or(E_NOTIMPL)? as HRESULT;
    succeeded(hr)
}

// Wine dlls/ole32/ole2.c, OleCreateStaticFromData. The default handler
// aggregates the cache and owns the site, the Ole stream and storage refs.
// Keep GetData ownership with the caller up to the successful SetData.
unsafe fn persist_static(
    iid: &Guid,
    format: &mut Format,
    medium: &mut Medium,
    site: *mut c_void,
    storage: *mut c_void,
) -> Fallible<ComPtr> {
    let class = match format.cf {
        CF_DIB | CF_BITMAP => CLSID_DIB,
        CF_METAFILEPICT => CLSID_METAFILE,
        CF_ENHMETAFILE => {
            log::warn!(
                "ole32!OleCreateStaticFromData: unsupported metafile format {}",
                format.cf
            );
            return Err(E_NOTIMPL);
        }
        _ => return Err(DV_E_CLIPFORMAT),
    };
    if medium.tymed & format.tymed == 0 {
        return Err(DV_E_TYMED);
    }
    // Validate the presentation before modifying any destination streams.
    if medium.data.is_null() {
        return Err(DV_E_STGMEDIUM);
    }
    match (format.cf, medium.tymed) {
        (CF_DIB, TYMED_HGLOBAL) => {
            Dib::parse(&read_global(medium.data)?)?;
        }
        (CF_METAFILEPICT, TYMED_MFPICT) => {
            let value = Payload::from_picture(medium.data)?;
            placeable_header(value.extent(false)?)?;
        }
        (CF_BITMAP, TYMED_GDI) => {
            if gdi32::GetObjectType(medium.data as usize) != 7 {
                return Err(DV_E_STGMEDIUM);
            }
        }
        _ => return Err(DV_E_TYMED),
    }
    format.tymed = medium.tymed;
    let mut key = format.clone();
    canonical(&mut key);
    if !static_format(class).is_some_and(|fixed| matches_format(&fixed, &key)) {
        return Err(DV_E_FORMATETC);
    }

    let mut object = null_mut();
    succeeded(super::OleCreateDefaultHandler(
        &class,
        null_mut(),
        &IID_OLE_OBJECT,
        &mut object,
    ))?;
    let object = ComPtr::from_raw(object).ok_or(E_FAIL)?;
    if !site.is_null() {
        ole_call(&object, 3, &[site as u64])?;
    }
    let cache = object.query_interface(&IID_CACHE2)?;
    let persist = object.query_interface(&IID_PERSIST_STORAGE)?;
    succeeded(coml2::WriteClassStg(storage, &class))?;
    ole_call(&persist, 5, &[storage as u64])?;
    let mut cookie = 0u32;
    let mut raw = caller_format(format);
    let fmt = addr_of_mut!(raw) as u64;
    ole_call(
        &cache,
        3,
        &[fmt, ADVF_PRIMEFIRST as u64, addr_of_mut!(cookie) as u64],
    )?;
    ole_call(&cache, 7, &[fmt, medium as *mut Medium as u64, 1])?;
    *medium = Medium::default();

    let mut name = null_mut::<u16>();
    if ole_call(&object, 16, &[1, addr_of_mut!(name) as u64]).is_err() {
        name = null_mut();
    }
    let hr = super::WriteFmtUserTypeStg(storage, format.cf, name);
    super::CoTaskMemFree(name.cast());
    succeeded(hr)?;
    ole_call(&persist, 7, &[storage as u64, 1])?;
    ole_call(&persist, 8, &[0])?;
    object.query_interface(iid)
}

pub unsafe extern "win64" fn OleCreateStaticFromData(
    source: *mut c_void,
    iid: *const Guid,
    render: u32,
    format: *const c_void,
    site: *mut c_void,
    storage: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if storage.is_null() {
        return E_INVALIDARG;
    }
    if render != OLERENDER_FORMAT {
        return super::OleCreateFromData(source, iid, render, format, site, storage, out);
    }
    let Ok(iid) = read_input(iid) else {
        return E_INVALIDARG;
    };
    let mut format = match owned_format(format.cast()) {
        Ok(fmt) => fmt,
        Err(hr) => return hr,
    };
    if [1, 2, 3, 15, 17]
        .iter()
        .any(|&slot| method(storage, slot).is_none())
    {
        return E_INVALIDARG;
    }
    let raw = caller_format(&mut format);
    let mut medium = match request_medium(source, &raw) {
        Ok(med) => med,
        Err(hr) => return hr,
    };
    let result = persist_static(&iid, &mut format, &mut medium, site, storage);
    if medium.tymed != 0 || !medium.release.is_null() {
        ReleaseStgMedium(addr_of_mut!(medium).cast());
    }
    match result {
        Ok(object) => {
            out.write_unaligned(object.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

// Interface and cache scenarios follow Wine 12.0-rc2 dlls/ole32/tests/ole2.c,
// Copyright 2005 Robert Shearman and 2017 Dmitry Timoshkov, LGPL-2.1-or-later.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::register_vtable;

    unsafe fn create(class: Guid) -> ComPtr {
        let mut object = null_mut();
        assert_eq!(
            CreateDataCache(null_mut(), &class, &IID_CACHE2, &mut object),
            S_OK
        );
        ComPtr::from_raw(object).unwrap()
    }

    unsafe fn invoke(object: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(object.as_ptr(), slot, args).expect("cache method") as HRESULT
    }

    fn fmt(cf: u16, tymed: u32) -> FormatEtc {
        FormatEtc {
            cf,
            tymed,
            ptd: null_mut(),
            aspect: DVASPECT_CONTENT,
            index: -1,
        }
    }

    unsafe fn register(object: &ComPtr, mut format: FormatEtc, flags: u32) -> (HRESULT, u32) {
        let mut buf = [0x51u8; 6];
        let cookie = buf.as_mut_ptr().add(1).cast::<u32>();
        let hr = invoke(
            object,
            3,
            &[addr_of_mut!(format) as u64, flags as u64, cookie as u64],
        );
        assert_eq!((buf[0], buf[5]), (0x51, 0x51));
        (hr, cookie.read_unaligned())
    }

    fn dib(width: u32, first: [u8; 4]) -> Vec<u8> {
        let mut bytes = vec![0u8; 40 + 4 * width as usize];
        bytes[0..4].copy_from_slice(&40u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&width.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&[1, 0, 32, 0]);
        bytes[20..24].copy_from_slice(&(width * 4).to_le_bytes());
        bytes[24..28].copy_from_slice(&1000u32.to_le_bytes());
        bytes[28..32].copy_from_slice(&1000u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&first);
        bytes
    }

    unsafe fn put(object: &ComPtr, slot: usize, mut format: FormatEtc, bytes: &[u8]) {
        let mut medium = Medium {
            tymed: TYMED_HGLOBAL,
            data: new_global(bytes).unwrap(),
            release: null_mut(),
        };
        assert_eq!(
            invoke(
                object,
                slot,
                &[addr_of_mut!(format) as u64, addr_of_mut!(medium) as u64, 0]
            ),
            S_OK
        );
        // Changing and freeing the caller's original must leave the cache intact.
        write_global(medium.data, &[0xee]).unwrap();
        ReleaseStgMedium(addr_of_mut!(medium).cast());
    }

    unsafe fn get(object: &ComPtr, mut format: FormatEtc) -> Fallible<Arc<[u8]>> {
        let mut medium = Medium::default();
        let hr = invoke(
            object,
            3,
            &[addr_of_mut!(format) as u64, addr_of_mut!(medium) as u64],
        );
        if hr < 0 {
            assert_eq!(medium.tymed, 0);
            return Err(hr);
        }
        assert_eq!(medium.tymed, TYMED_HGLOBAL);
        assert!(medium.release.is_null());
        let bytes = read_global(medium.data);
        ReleaseStgMedium(addr_of_mut!(medium).cast());
        bytes
    }

    unsafe extern "win64" fn outer_query(
        this: *mut ComObj<()>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    #[test]
    fn cache_factory_identity_and_aggregation() {
        unsafe {
            let factory: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = CreateDataCache;
            assert_eq!(
                crate::lookup("ole32.dll", "CreateDataCache"),
                Some(factory as *const ())
            );
            let class = Guid::default();
            assert_eq!(
                factory(null_mut(), &class, &IID_UNKNOWN, null_mut()),
                E_POINTER
            );
            let mut buf = [0x9eu8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                factory(null_mut(), &class, &IID_ADVISE_SINK, out),
                E_NOINTERFACE
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(factory(null_mut(), &class, &IID_UNKNOWN, out), S_OK);
            assert_eq!((buf[0], buf[9]), (0x9e, 0x9e));
            let object = ComPtr::from_raw(out.read_unaligned()).unwrap();
            for iid in [
                IID_CACHE,
                IID_CACHE2,
                IID_CONTROL,
                IID_DATA,
                IID_VIEW,
                IID_VIEW2,
                IID_PERSIST,
                IID_PERSIST_STORAGE,
            ] {
                let iface = object.query_interface(&iid).unwrap();
                let identity = iface.query_interface(&IID_UNKNOWN).unwrap();
                assert_eq!(identity.as_ptr(), object.as_ptr());
                assert_eq!(
                    iface.as_ptr() == object.as_ptr(),
                    matches!(iid, IID_CACHE | IID_CACHE2)
                );
            }
            assert_eq!(com_call_release(object.into_raw()), 0);

            let table = register_vtable([
                outer_query as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]);
            let outer = ComObj::new(table.as_ptr(), ());
            assert_eq!(factory(outer.cast(), &class, &IID_CACHE, out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(factory(outer.cast(), &class, &IID_UNKNOWN, out), S_OK);
            let inner = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let cache = inner.query_interface(&IID_CACHE2).unwrap();
            assert_ne!(cache.as_ptr(), inner.as_ptr());
            assert_eq!(ComObj::ref_count(outer), 2);
            assert_eq!(
                cache.query_interface(&IID_UNKNOWN).unwrap().as_ptr(),
                outer.cast()
            );
            drop(cache);
            assert_eq!(ComObj::release(outer), 0);
            assert_eq!(com_call_release(inner.into_raw()), 0);
        }
    }

    #[test]
    fn cache_format_validation_and_enumeration_survive_eviction() {
        unsafe {
            let object = create(Guid::default());
            assert_eq!(invoke(&object, 3, &[0, 0, 0]), E_INVALIDARG);
            assert_eq!(
                register(&object, fmt(CF_DIB, TYMED_GDI), 0),
                (DV_E_TYMED, 0)
            );
            let mut icon = fmt(CF_DIB, TYMED_HGLOBAL);
            icon.aspect = DVASPECT_ICON;
            assert_eq!(register(&object, icon, 0), (DV_E_FORMATETC, 0));
            let text = fmt(1, TYMED_HGLOBAL);
            assert_eq!(
                register(&object, text, ADVF_NODATA),
                (CACHE_S_FORMATETC_NOTSUPPORTED, 2)
            );
            assert_eq!(register(&object, text, 0), (CACHE_S_SAMECACHE, 2));
            assert_eq!(register(&object, fmt(CF_BITMAP, TYMED_GDI), 0), (S_OK, 3));
            assert_eq!(
                register(&object, fmt(CF_DIB, TYMED_HGLOBAL), 0),
                (CACHE_S_SAMECACHE, 3)
            );

            let mut it = null_mut::<c_void>();
            assert_eq!(invoke(&object, 5, &[addr_of_mut!(it) as u64]), S_OK);
            let it = ComPtr::from_raw(it).unwrap();
            assert_eq!(invoke(&object, 4, &[2]), S_OK);
            assert_eq!(invoke(&object, 4, &[2]), OLE_E_NOCONNECTION);
            assert_eq!(com_call_release(object.into_raw()), 0);

            let mut rows = [0xa5u8; 170];
            let row = rows.as_mut_ptr().add(1);
            let mut fetched = 0u32;
            assert_eq!(
                invoke(&it, 3, &[4, row as u64, addr_of_mut!(fetched) as u64]),
                S_FALSE
            );
            assert_eq!(fetched, 3);
            for (index, (cf, medium, flags, id)) in [
                (1, TYMED_HGLOBAL, ADVF_NODATA, 2u32),
                (CF_DIB, TYMED_HGLOBAL, 0, 3),
                (CF_BITMAP, TYMED_GDI, 0, 3),
            ]
            .into_iter()
            .enumerate()
            {
                let entry = row.add(56 * index);
                let format = entry.cast::<FormatEtc>().read_unaligned();
                assert_eq!((format.cf, format.tymed, format.index), (cf, medium, -1));
                assert_eq!(entry.add(32).cast::<u32>().read_unaligned(), flags);
                assert_eq!(entry.add(40).cast::<usize>().read_unaligned(), 0);
                assert_eq!(entry.add(48).cast::<u32>().read_unaligned(), id);
            }
            assert_eq!((rows[0], rows[169]), (0xa5, 0xa5));
            let picture = create(CLSID_DIB);
            assert_eq!(
                register(&picture, fmt(CF_DIB, TYMED_HGLOBAL), 0),
                (CACHE_S_SAMECACHE, 1)
            );
            assert_eq!(register(&picture, text, 0), (DV_E_FORMATETC, 0));
        }
    }

    #[test]
    fn cache_update_without_explicit_object_uses_only_the_current_running_source() {
        unsafe {
            let source = create(CLSID_DIB);
            let source_data = source.query_interface(&IID_DATA).unwrap();
            let format = fmt(CF_DIB, TYMED_HGLOBAL);
            let object = create(Guid::default());
            let control = object.query_interface(&IID_CONTROL).unwrap();
            let data = object.query_interface(&IID_DATA).unwrap();
            assert_eq!(register(&object, format, ADVF_PRIMEFIRST), (S_OK, 2));
            let refresh = || invoke(&object, 8, &[0, UPDFCACHE_NORMALCACHE as u64, 0]);
            assert_eq!(refresh(), E_INVALIDARG);
            assert_eq!(invoke(&control, 3, &[source_data.as_usize() as u64]), S_OK);
            for color in [[7, 12, 33, 0], [91, 74, 22, 0]] {
                let pixels = dib(2, color);
                put(&source_data, 7, format, &pixels);
                assert_eq!(refresh(), S_OK);
                assert_eq!(&get(&data, format).unwrap()[..pixels.len()], pixels);
            }
            assert_eq!(invoke(&control, 4, &[]), S_OK);
            assert_eq!(refresh(), E_INVALIDARG);
            assert_eq!(&get(&data, format).unwrap()[40..44], &[91, 74, 22, 0]);
        }
    }

    #[test]
    fn cache_transfer_copy_and_update_from_data_object() {
        unsafe {
            let source = create(CLSID_DIB);
            let source_data = source.query_interface(&IID_DATA).unwrap();
            let mut format = fmt(CF_DIB, TYMED_HGLOBAL);
            let bytes = dib(2, [0x11, 0x22, 0x33, 0]);
            assert_eq!(get(&source_data, format), Err(OLE_E_BLANK));
            put(&source_data, 7, format, &bytes);
            assert_eq!(&get(&source_data, format).unwrap()[..bytes.len()], bytes);
            let object = create(Guid::default());
            let data = object.query_interface(&IID_DATA).unwrap();
            assert_eq!(register(&object, fmt(0, 0), 0), (S_OK, 2));
            assert_eq!(invoke(&object, 6, &[source_data.as_usize() as u64]), S_OK);
            assert_eq!(&get(&data, format).unwrap()[..bytes.len()], bytes);
            assert_eq!(
                invoke(&object, 9, &[DISCARDCACHE_SAVEIFDIRTY as u64]),
                E_FAIL
            );
            assert_eq!(invoke(&object, 9, &[DISCARDCACHE_NOSAVE as u64]), S_OK);
            assert_eq!(get(&data, format), Err(OLE_E_BLANK));
            assert_eq!(
                invoke(
                    &object,
                    8,
                    &[source_data.as_usize() as u64, UPDFCACHE_IFBLANK as u64, 0]
                ),
                S_OK
            );

            let mut dest = Medium {
                tymed: TYMED_HGLOBAL,
                data: new_global(&[9; 8]).unwrap(),
                release: null_mut(),
            };
            assert_eq!(
                invoke(
                    &data,
                    4,
                    &[addr_of_mut!(format) as u64, addr_of_mut!(dest) as u64]
                ),
                STG_E_MEDIUMFULL
            );
            assert_eq!(&read_global(dest.data).unwrap()[..8], [9; 8]);
            ReleaseStgMedium(addr_of_mut!(dest).cast());

            // fRelease transfers exactly one owner reference. The owner in
            // this fixture frees the HGLOBAL when its own final ref goes.
            let handle = new_global(&bytes).unwrap();
            let table = register_vtable([
                0,
                com_add_ref::<Transferred> as *const () as usize,
                com_release::<Transferred> as *const () as usize,
            ]);
            let release = ComObj::new(
                table.as_ptr(),
                Transferred {
                    tymed: TYMED_HGLOBAL,
                    data: handle as usize,
                    release: 0,
                },
            );
            ComObj::add_ref(release);
            let mut incoming = Medium {
                tymed: TYMED_HGLOBAL,
                data: handle,
                release: release.cast(),
            };
            assert_eq!(
                invoke(
                    &object,
                    7,
                    &[
                        addr_of_mut!(format) as u64,
                        addr_of_mut!(incoming) as u64,
                        1
                    ]
                ),
                S_OK
            );
            assert_eq!(ComObj::ref_count(release), 2);
            assert_eq!(invoke(&object, 4, &[2]), S_OK);
            assert_eq!(ComObj::ref_count(release), 1);
            assert_eq!(ComObj::release(release), 0);
            assert_eq!(get(&data, format), Err(OLE_E_BLANK));
        }
    }

    #[test]
    fn cache_packet_target_device_uses_counted_ansi_and_rebased_offsets() {
        unsafe {
            let mut format = static_format(CLSID_DIB).unwrap();
            format.target = vec![
                20, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, b'D', 0, b'r', 0, b'v', 0, 0, 0,
            ];
            let frame = Frame {
                format,
                flags: ADVF_NODATA,
                payload: Some(Payload::Bytes(Arc::from(dib(1, [2, 4, 6, 0])))),
            };
            let mut wire = serialize(&frame, false).unwrap();
            assert_eq!(dword(&wire, 8), Ok(12));
            assert_eq!(&wire[12..20], &[8, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(&wire[20..24], b"Drv\0");
            assert_eq!(dword(&wire, 24), Ok(DVASPECT_CONTENT));
            let decoded = parse_presentation(&wire).unwrap();
            assert_eq!(decoded.format.target, frame.format.target);
            wire[12] = 32;
            assert!(parse_presentation(&wire).is_err());
        }
    }

    #[test]
    fn cache_packet_bounds_and_roundtrip() {
        unsafe {
            let bytes = dib(2, [0x33, 0x22, 0x11, 0]);
            let frame = Frame {
                format: static_format(CLSID_DIB).unwrap(),
                flags: 17,
                payload: Some(Payload::Bytes(Arc::from(bytes.clone()))),
            };
            let packet = serialize(&frame, false).unwrap();
            assert_eq!(&packet[..8], &[255, 255, 255, 255, 8, 0, 0, 0]);
            assert_eq!(dword(&packet, 28), Ok(200));
            assert_eq!(dword(&packet, 32), Ok(100));
            assert_eq!(dword(&packet, 36), Ok(bytes.len() as u32));
            let decoded = parse_presentation(&packet).unwrap();
            assert_eq!(decoded.flags, 17);
            assert_eq!(
                decoded.payload.as_ref().map(Payload::bytes),
                Some(bytes.as_slice())
            );
            for end in 0..packet.len() {
                assert!(
                    parse_presentation(&packet[..end]).is_err(),
                    "short packet {end}"
                );
            }
            let bmp = serialize(&frame, true).unwrap();
            assert_eq!(&bmp[..2], b"BM");
            assert_eq!(dword(&bmp, 10), Ok(54));
            assert_eq!(
                parse_contents(&bmp).unwrap().as_deref(),
                Some(bytes.as_slice())
            );
            let mut broken = bytes;
            broken[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
            broken[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
            assert!(Dib::parse(&broken).is_err());
        }
    }

    type ViewRecord = Mutex<Vec<(u32, i32)>>;
    unsafe extern "win64" fn changed(this: *mut ComObj<ViewRecord>, aspect: u32, index: i32) {
        (*this)
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((aspect, index));
    }

    unsafe extern "win64" fn abort_draw(context: usize) -> BOOL {
        (context != 0x1234_5678) as BOOL
    }

    #[test]
    fn cache_view_draws_bitmap_and_freezes_with_deferred_advice() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let object = create(CLSID_DIB);
            let data = object.query_interface(&IID_DATA).unwrap();
            let view = object.query_interface(&IID_VIEW2).unwrap();
            let format = fmt(CF_DIB, TYMED_HGLOBAL);
            let sink_table = register_vtable([
                0,
                com_add_ref::<ViewRecord> as *const () as usize,
                com_release::<ViewRecord> as *const () as usize,
                0,
                changed as *const () as usize,
            ]);
            let sink = ComObj::new(sink_table.as_ptr(), ViewRecord::default());
            assert_eq!(
                invoke(&view, 7, &[1, ADVF_PRIMEFIRST as u64, sink as u64]),
                S_OK
            );
            let mut listener = null_mut::<c_void>();
            assert_eq!(
                invoke(&view, 8, &[0, 0, addr_of_mut!(listener) as u64]),
                S_OK
            );
            assert_eq!(listener, sink.cast());
            assert_eq!(com_call_release(listener), 2);
            let first = dib(2, [0, 0, 255, 0]);
            put(&object, 7, format, &first);
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateBitmap(2, 1, 1, 32, std::ptr::null());
            let old = gdi32::SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            let mut bounds = RECT::new(0, 0, 2, 1);
            let mut size = [0i32; 2];
            let extent = [1, u32::MAX as u64, 0, size.as_mut_ptr() as u64];
            assert_eq!(invoke(&view, 9, &extent), S_OK);
            assert_eq!(size, [200, 100]);
            let mut token = 0u32;
            assert_eq!(
                invoke(
                    &view,
                    5,
                    &[1, u32::MAX as u64, 0, addr_of_mut!(token) as u64]
                ),
                S_OK
            );
            put(&object, 7, format, &dib(1, [0, 255, 0, 0]));
            assert_eq!((*sink).inner.lock().unwrap().len(), 2);
            let call = super::super::advisory::OleDraw;
            assert_eq!(call(object.as_ptr(), 1, dc, &bounds), S_OK);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0000ff);
            let converted = bitmap_to_dib(bitmap).unwrap();
            assert_eq!(dword(&converted, 16), Ok(0));
            assert_eq!(Dib::parse(&converted).unwrap().pixels, 40);
            assert_eq!(&converted[40..43], &[0, 0, 255]);
            assert_eq!(invoke(&view, 6, &[token as u64]), S_OK);
            assert_eq!(invoke(&view, 6, &[token as u64]), OLE_E_NOCONNECTION);
            assert_eq!(*(*sink).inner.lock().unwrap(), [(1, -1), (1, -1), (1, -1)]);
            assert_eq!(invoke(&view, 9, &extent), S_OK);
            assert_eq!(size, [100, 100]);
            let callback = abort_draw as *const () as usize;
            crate::com::register_vtable_ptrs(&[callback]);
            let entry = method(view.as_ptr(), 3).unwrap();
            let status = crate::call_guest11(
                entry,
                [
                    view.as_usize() as u64,
                    1,
                    u32::MAX as u64,
                    0,
                    0,
                    0,
                    dc as u64,
                    addr_of_mut!(bounds) as u64,
                    0,
                    callback as u64,
                    0x1234_5678,
                ],
            );
            assert_eq!(status.map(|v| v as HRESULT), Some(E_ABORT));
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0000ff);
            assert_eq!(call(object.as_ptr(), 1, dc, &bounds), S_OK);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x00ff00);

            let mut bitmap_format = fmt(CF_BITMAP, TYMED_GDI);
            let mut medium = Medium::default();
            assert_eq!(
                invoke(
                    &data,
                    3,
                    &[
                        addr_of_mut!(bitmap_format) as u64,
                        addr_of_mut!(medium) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(medium.tymed, TYMED_GDI);
            assert_ne!(medium.data as usize, bitmap);
            assert_eq!(
                invoke(
                    &object,
                    7,
                    &[
                        addr_of_mut!(bitmap_format) as u64,
                        addr_of_mut!(medium) as u64,
                        0
                    ]
                ),
                S_OK
            );
            ReleaseStgMedium(addr_of_mut!(medium).cast());
            let converted = get(&data, format).unwrap();
            assert_eq!(&converted[40..43], &[0, 255, 0]);
            assert_eq!(invoke(&view, 7, &[0, 0, 0]), S_OK);
            assert_eq!(ComObj::release(sink), 0);
            assert_ne!(gdi32::SelectObject(dc, old), 0);
            assert_ne!(gdi32::DeleteObject(bitmap), 0);
            assert_ne!(gdi32::DeleteDC(dc), 0);
        }
    }

    struct Producer {
        sink: Mutex<Option<ComPtr>>,
        result: Mutex<Vec<u32>>,
    }

    unsafe extern "win64" fn source_advise(
        this: *mut ComObj<Producer>,
        format: *mut FormatEtc,
        flags: u32,
        listener: *mut c_void,
        cookie: *mut u32,
    ) -> HRESULT {
        if format.read_unaligned().cf != CF_DIB || listener.is_null() || cookie.is_null() {
            return E_INVALIDARG;
        }
        let source = &(*this).inner;
        source
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(flags);
        *source.sink.lock().unwrap_or_else(|e| e.into_inner()) = ComPtr::retain(listener);
        cookie.write_unaligned(37);
        let Ok(handle) = new_global(&dib(1, [17, 34, 51, 0])) else {
            return E_OUTOFMEMORY;
        };
        let mut med = Medium {
            tymed: TYMED_HGLOBAL,
            data: handle,
            release: null_mut(),
        };
        com_call_slot_raw(listener, 3, &[format as u64, addr_of_mut!(med) as u64]);
        ReleaseStgMedium(addr_of_mut!(med).cast());
        S_OK
    }

    unsafe extern "win64" fn source_unadvise(this: *mut ComObj<Producer>, cookie: u32) -> HRESULT {
        let source = &(*this).inner;
        source
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cookie);
        let old = source.sink.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old);
        S_OK
    }

    #[test]
    fn cache_control_subscribes_once_and_unsubscribes_without_holding_locks() {
        unsafe {
            let object = create(Guid::default());
            let data = object.query_interface(&IID_DATA).unwrap();
            let control = object.query_interface(&IID_CONTROL).unwrap();
            let table = register_vtable([
                0,
                com_add_ref::<Producer> as *const () as usize,
                com_release::<Producer> as *const () as usize,
                0,
                0,
                0,
                0,
                0,
                0,
                source_advise as *const () as usize,
                source_unadvise as *const () as usize,
            ]);
            let source = ComObj::new(
                table.as_ptr(),
                Producer {
                    sink: Mutex::new(None),
                    result: Mutex::new(Vec::new()),
                },
            );
            let format = fmt(CF_DIB, TYMED_HGLOBAL);
            assert_eq!(
                register(&object, format, ADVF_PRIMEFIRST | ADVFCACHE_ONSAVE),
                (S_OK, 2)
            );
            assert_eq!(invoke(&control, 3, &[source as u64]), S_OK);
            assert_eq!(invoke(&control, 3, &[source as u64]), S_OK);
            assert_eq!(&get(&data, format).unwrap()[40..43], &[17, 34, 51]);
            assert_eq!(*(*source).inner.result.lock().unwrap(), [ADVF_PRIMEFIRST]);
            assert_eq!(invoke(&object, 4, &[2]), S_OK);
            assert_eq!(
                *(*source).inner.result.lock().unwrap(),
                [ADVF_PRIMEFIRST, 37]
            );
            assert_eq!(register(&object, format, 0), (S_OK, 3));
            assert_eq!(invoke(&control, 4, &[]), S_OK);
            assert_eq!(invoke(&control, 4, &[]), S_OK);
            assert_eq!(
                *(*source).inner.result.lock().unwrap(),
                [ADVF_PRIMEFIRST, 37, 0, 37]
            );
            assert!((*source).inner.sink.lock().unwrap().is_none());
            assert_eq!(ComObj::release(source), 0);
        }
    }

    unsafe fn storage(class: Guid) -> ComPtr {
        let mut bytes = null_mut();
        assert_eq!(
            coml2::CreateILockBytesOnHGlobal(null_mut(), 1, &mut bytes),
            S_OK
        );
        let mut out = null_mut();
        assert_eq!(
            coml2::StgCreateDocfileOnILockBytes(bytes, 0x1012, 0, &mut out),
            S_OK
        );
        com_call_release(bytes);
        assert_eq!(coml2::WriteClassStg(out, &class), S_OK);
        ComPtr::from_raw(out).unwrap()
    }

    #[test]
    fn cache_persistence_uses_contents_or_olepres_and_keeps_prior_data_on_failed_load() {
        unsafe {
            for class in [Guid::default(), CLSID_DIB] {
                let stg = storage(class);
                let addr = stg.as_usize() as u64;
                let object = create(class);
                let persist = object.query_interface(&IID_PERSIST_STORAGE).unwrap();
                assert_eq!(invoke(&persist, 5, &[addr]), S_OK);
                assert_eq!(invoke(&persist, 5, &[addr]), CO_E_ALREADYINITIALIZED);
                let mut returned = Guid::default();
                assert_eq!(invoke(&persist, 3, &[addr_of_mut!(returned) as u64]), S_OK);
                assert!(returned == class);
                let format = fmt(CF_DIB, TYMED_HGLOBAL);
                let expected = if class == CLSID_DIB {
                    (CACHE_S_SAMECACHE, 1)
                } else {
                    (S_OK, 2)
                };
                assert_eq!(register(&object, format, 0), expected);
                let bytes = dib(2, [7, 8, 9, 0]);
                put(&object, 7, format, &bytes);
                assert_eq!(invoke(&persist, 4, &[]), S_OK);
                assert_eq!(invoke(&persist, 7, &[addr, 1]), S_OK);
                assert_eq!(invoke(&persist, 8, &[0]), S_OK);
                assert_eq!(invoke(&persist, 4, &[]), S_FALSE);
                let name = if class == CLSID_DIB {
                    "CONTENTS"
                } else {
                    "\u{2}OlePres000"
                };
                let packet = read_stream(stg.as_ptr(), name).unwrap().unwrap();
                let offset = if class == CLSID_DIB { 14 } else { 40 };
                assert_eq!(&packet[offset..offset + bytes.len()], bytes);
                assert_eq!(invoke(&persist, 9, &[]), S_OK);

                let other = create(Guid::default());
                let loaded = other.query_interface(&IID_PERSIST_STORAGE).unwrap();
                let data = other.query_interface(&IID_DATA).unwrap();
                assert_eq!(invoke(&loaded, 6, &[addr]), S_OK);
                assert_eq!(&get(&data, format).unwrap()[..bytes.len()], bytes);
                put(&other, 7, format, &dib(1, [1, 2, 3, 0]));
                assert_eq!(invoke(&other, 9, &[DISCARDCACHE_NOSAVE as u64]), S_OK);
                assert_eq!(&get(&data, format).unwrap()[..bytes.len()], bytes);
                let stream = storage_stream(stg.as_ptr(), name, 0x1002, true).unwrap();
                write_exact(&stream, &[0xff; 4]).unwrap();
                drop(stream);
                assert!(invoke(&loaded, 6, &[addr]) < 0);
                assert_eq!(&get(&data, format).unwrap()[..bytes.len()], bytes);
            }
        }
    }
    #[test]
    fn static_from_data_creates_persisted_picture_and_rejects_nonpictures() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            type Create = unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                u32,
                *const c_void,
                *mut c_void,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT;
            let create_static: Create = OleCreateStaticFromData;
            assert_eq!(
                crate::lookup("ole32.dll", "OleCreateStaticFromData"),
                Some(create_static as *const ())
            );
            let source = create(Guid::default());
            let data = source.query_interface(&IID_DATA).unwrap();
            let format = fmt(CF_DIB, TYMED_HGLOBAL);
            let text = fmt(1, TYMED_HGLOBAL);
            assert_eq!(register(&source, format, 0), (S_OK, 2));
            assert_eq!(
                register(&source, text, 0),
                (CACHE_S_FORMATETC_NOTSUPPORTED, 3)
            );
            let stg = storage(Guid::default());
            let mut slot = [0x77u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
            let call = |fmt: *const FormatEtc, storage, dest| {
                create_static(
                    data.as_ptr(),
                    &IID_OLE_OBJECT,
                    OLERENDER_FORMAT,
                    fmt.cast(),
                    null_mut(),
                    storage,
                    dest,
                )
            };
            assert_eq!(call(&format, null_mut(), out), E_INVALIDARG);
            assert_eq!(call(&format, stg.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(call(std::ptr::null(), stg.as_ptr(), out), E_INVALIDARG);
            assert_eq!(call(&format, stg.as_ptr(), out), OLE_E_BLANK);
            put(&source, 7, text, b"not a picture\0");
            assert_eq!(call(&text, stg.as_ptr(), out), DV_E_CLIPFORMAT);
            put(&source, 7, format, &[1; 8]);
            assert_eq!(call(&format, stg.as_ptr(), out), DV_E_STGMEDIUM);
            assert!(out.read_unaligned().is_null());
            assert!(read_stream(stg.as_ptr(), "CONTENTS").unwrap().is_none());
            let bytes = dib(1, [0x19, 0x25, 0x33, 0]);
            put(&source, 7, format, &bytes);
            assert_eq!(call(&format, stg.as_ptr(), out), S_OK);
            assert_eq!((slot[0], slot[9]), (0x77, 0x77));
            let object = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let persist = object.query_interface(&IID_PERSIST).unwrap();
            let mut class = Guid::default();
            assert_eq!(invoke(&persist, 3, &[addr_of_mut!(class) as u64]), S_OK);
            assert!(class == CLSID_DIB);
            class = Guid::default();
            assert_eq!(coml2::ReadClassStg(stg.as_ptr(), &mut class), S_OK);
            assert!(class == CLSID_DIB);
            let cached = object.query_interface(&IID_DATA).unwrap();
            assert_eq!(&get(&cached, format).unwrap()[..bytes.len()], bytes);
            let contents = read_stream(stg.as_ptr(), "CONTENTS").unwrap().unwrap();
            assert_eq!(&contents[14..14 + bytes.len()], bytes);
            for name in ["\u{1}Ole", "\u{1}CompObj"] {
                assert!(!read_stream(stg.as_ptr(), name).unwrap().unwrap().is_empty());
            }
        }
    }
    // A METAHEADER followed by SETPIXEL (COLORREF, y, x) and META_EOF.
    fn wmf() -> Vec<u8> {
        [
            1u16, 9, 0x300, 19, 0, 0, 7, 0, 0, 7, 0, 0x041f, 0x3412, 0x56, 635, 1270, 3, 0, 0,
        ]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect()
    }

    #[test]
    fn cache_wmf_packet_roundtrip_checks_headers_and_records() {
        unsafe {
            let bits = wmf();
            let frame = Frame {
                format: static_format(CLSID_METAFILE).unwrap(),
                flags: ADVF_NODATA,
                payload: Some(Payload::from_wmf(&bits, 2540, 1270).unwrap()),
            };
            let packet = serialize(&frame, false).unwrap();
            assert_eq!(dword(&packet, 4), Ok(CF_METAFILEPICT as u32));
            assert_eq!(dword(&packet, 28), Ok(2540));
            assert_eq!(dword(&packet, 32), Ok(1270));
            assert_eq!(&packet[40..], bits);
            let decoded = parse_presentation(&packet).unwrap();
            assert_eq!(decoded.format.tymed, TYMED_MFPICT);
            let payload = decoded.payload.unwrap();
            assert_eq!(payload.extent(false), Ok([2540, 1270]));
            assert_eq!(payload.bytes(), bits);

            let mut packet = serialize(&frame, true).unwrap();
            assert_eq!(dword(&packet, 0), Ok(PLACEABLE_KEY));
            assert_eq!(&packet[10..16], &[64, 2, 32, 1, 64, 2]);
            assert_eq!(&packet[22..], bits);
            let picture = parse_placeable(&packet).unwrap().unwrap();
            assert_eq!(picture.extent(false), Ok([2540, 1270]));
            assert_eq!(picture.bytes(), bits);
            for end in 1..packet.len() {
                assert!(parse_placeable(&packet[..end]).is_err(), "short WMF {end}");
            }
            packet[20] ^= 1;
            assert!(parse_placeable(&packet).is_err());
            packet[20] ^= 1;
            packet[14..16].fill(0);
            let checksum = placeable_checksum(&packet);
            packet[20..22].copy_from_slice(&checksum.to_le_bytes());
            assert!(parse_placeable(&packet).is_err());
            assert!(placeable_header([i32::MAX, 1270]).is_err());
        }
    }

    #[test]
    fn cache_wmf_handles_draw_and_static_storage_have_independent_owners() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let bits = wmf();
            let source = create(CLSID_METAFILE);
            let data = source.query_interface(&IID_DATA).unwrap();
            let view = source.query_interface(&IID_VIEW2).unwrap();
            let mut format = fmt(CF_METAFILEPICT, TYMED_MFPICT);
            assert_eq!(
                super::super::OleQueryCreateFromData(data.as_ptr()),
                0x0004_0001
            );
            let metrics = [MM_ANISOTROPIC, 2540, 1270];
            let handle = create_metafile_pict(metrics, &bits).unwrap();
            let original = read_metafile_pict(handle).unwrap().1;
            let mut input = Medium {
                tymed: TYMED_MFPICT,
                data: handle as *mut c_void,
                release: null_mut(),
            };
            let fmt = addr_of_mut!(format) as u64;
            assert_eq!(
                invoke(&source, 7, &[fmt, addr_of_mut!(input) as u64, 1]),
                S_OK
            );
            let mut output = Medium::default();
            assert_eq!(invoke(&data, 3, &[fmt, addr_of_mut!(output) as u64]), S_OK);
            assert_eq!(output.tymed, TYMED_MFPICT);
            assert!(output.release.is_null());
            assert_ne!(input.data, output.data);
            let (copied_metrics, copy) = read_metafile_pict(output.data as usize).unwrap();
            assert_eq!(copied_metrics, metrics);
            assert_ne!(copy, original);
            assert_eq!(gdi32::metafile_bits(copy).as_deref(), Some(&bits[..]));
            ReleaseStgMedium(addr_of_mut!(output).cast());
            assert!(gdi32::metafile_bits(copy).is_none());
            let mut size = [0i32; 2];
            assert_eq!(
                invoke(&view, 9, &[1, u32::MAX as u64, 0, size.as_mut_ptr() as u64]),
                S_OK
            );
            assert_eq!(size, [2540, 1270]);

            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateBitmap(24, 12, 1, 32, std::ptr::null());
            let old = gdi32::SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            let mode = gdi32::GetMapMode(dc);
            let bounds = RECT::new(2, 1, 22, 11);
            assert_eq!(super::super::OleDraw(view.as_ptr(), 1, dc, &bounds), S_OK);
            assert_eq!(gdi32::GetMapMode(dc), mode);
            assert_eq!(gdi32::GetPixel(dc, 12, 6), 0x56_34_12);
            assert_eq!(gdi32::GetPixel(dc, 2, 1), 0);
            assert_eq!(gdi32::SelectObject(dc, old), bitmap);
            gdi32::DeleteObject(bitmap);
            gdi32::DeleteDC(dc);

            let stg = storage(Guid::default());
            let mut out = null_mut();
            assert_eq!(
                OleCreateStaticFromData(
                    data.as_ptr(),
                    &IID_OLE_OBJECT,
                    OLERENDER_FORMAT,
                    (fmt as *const FormatEtc).cast(),
                    null_mut(),
                    stg.as_ptr(),
                    &mut out
                ),
                S_OK
            );
            let object = ComPtr::from_raw(out).unwrap();
            let mut class = Guid::default();
            assert_eq!(coml2::ReadClassStg(stg.as_ptr(), &mut class), S_OK);
            assert!(class == CLSID_METAFILE);
            let packet = read_stream(stg.as_ptr(), "CONTENTS").unwrap().unwrap();
            assert_eq!(&packet[22..], bits);
            drop(object);
            drop(source);
            drop(data);
            drop(view);
            assert!(gdi32::metafile_bits(original).is_none());
            let loaded = create(Guid::default());
            let persist = loaded.query_interface(&IID_PERSIST_STORAGE).unwrap();
            assert_eq!(invoke(&persist, 6, &[stg.as_ptr() as u64]), S_OK);
            let data = loaded.query_interface(&IID_DATA).unwrap();
            assert_eq!(invoke(&data, 3, &[fmt, addr_of_mut!(output) as u64]), S_OK);
            let (after, file) = read_metafile_pict(output.data as usize).unwrap();
            assert_eq!(after, metrics);
            assert_eq!(gdi32::metafile_bits(file).as_deref(), Some(&bits[..]));
            ReleaseStgMedium(addr_of_mut!(output).cast());
        }
    }

    #[test]
    fn cache_enhanced_metafile_failure_keeps_medium_with_caller() {
        unsafe {
            let cache = create(CLSID_ENHMETAFILE);
            let mut format = fmt(CF_ENHMETAFILE, TYMED_ENHMF);
            let mut value = 0u64;
            let mut input = Medium {
                tymed: TYMED_ENHMF,
                data: addr_of_mut!(value).cast(),
                release: null_mut(),
            };
            let medium = addr_of_mut!(input) as u64;
            assert_eq!(
                invoke(&cache, 7, &[addr_of_mut!(format) as u64, medium, 1]),
                E_NOTIMPL
            );
            assert_eq!(input.data, addr_of_mut!(value).cast());
            let frame = Frame {
                format: static_format(CLSID_ENHMETAFILE).unwrap(),
                flags: 0,
                payload: None,
            };
            assert_eq!(serialize(&frame, true), Err(E_NOTIMPL));
            let mut header = [0xff; 8];
            header[4..8].copy_from_slice(&u32::from(CF_ENHMETAFILE).to_le_bytes());
            assert!(matches!(parse_presentation(&header), Err(E_NOTIMPL)));
        }
    }
}
