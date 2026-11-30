// Ported from Wine 11.23 dlls/thumbcache/ (LGPL-2.1-or-later)
//! `thumbcache.dll`: Windows Shell Thumbnail Cache COM runtime.
//!
//! Implements:
//! - `CLSID_LocalThumbnailCache`: `IThumbnailCache`, `IThumbnailSettings`, `IThumbnailCachePrimer`
//!   with deterministic 16-byte `WTS_THUMBNAILID` hashing, in-memory cached 32bpp DIB thumbnails
//!   backed by `gdi32::CreateDIBSection`, and `WTS_INCACHEONLY` / `WTS_EXTRACTDONOTCACHE` flags.
//! - `CLSID_SharedBitmap`: `ISharedBitmap` owning a GDI `HBITMAP` with `GetSharedBitmap`,
//!   `GetSize`, `GetFormat`, `InitializeBitmap`, and `Detach`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IUnknown,
};
use crate::misc::gdi32::{CreateDIBSection, DeleteObject, GetObjectW};
use crate::misc::ole32::CoTaskMemFree;
use crate::strings;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

struct RetainedCom(usize);

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_call_release(self.0 as *mut c_void);
            }
        }
    }
}

impl RetainedCom {
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, CLSIDs, IIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub const WTS_E_FAILEDEXTRACTION: HRESULT = 0x8004_B200u32 as HRESULT;

pub const CLSID_LocalThumbnailCache: Guid = guid("50ef4544-ac9f-4a8e-b21b-8a26180db13f");
pub const CLSID_SharedBitmap: Guid = guid("4db26476-6787-4046-b836-e8412a9e8a27");

pub const IID_ISharedBitmap: Guid = guid("091162a4-bc96-411f-aae8-c5122cd03363");
pub const IID_IThumbnailCache: Guid = guid("f676c15d-596a-4ce2-8234-33996f445db1");
pub const IID_IThumbnailSettings: Guid = guid("f4376f00-bef5-4d45-80f3-1e023bbf1209");
pub const IID_IThumbnailCachePrimer: Guid = guid("0f03f8fe-2b26-46f0-965a-212aa8d66b76");

// WTS_FLAGS
const WTS_INCACHEONLY: u32 = 0x0000_0001;
const WTS_EXTRACTDONOTCACHE: u32 = 0x0000_0020;

// WTS_CACHEFLAGS
const WTS_DEFAULT: u32 = 0x0000_0000;
const WTS_CACHED: u32 = 0x0000_0002;

// WTS_ALPHATYPE
const WTSAT_UNKNOWN: u32 = 0;
const WTSAT_ARGB: u32 = 2;

// SIGDN constants
const SIGDN_NORMALDISPLAY: u32 = 0x0000_0000;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

static MODULE_REFS: AtomicU32 = AtomicU32::new(0);

fn lock_module() {
    MODULE_REFS.fetch_add(1, Ordering::AcqRel);
}

fn unlock_module() {
    let _ = MODULE_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
        Some(v.saturating_sub(1))
    });
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WTS_THUMBNAILID {
    pub rgb_key: [u8; 16],
}

const _: () = assert!(std::mem::size_of::<WTS_THUMBNAILID>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SIZE {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BITMAP_HEADER {
    bm_type: i32,
    bm_width: i32,
    bm_height: i32,
    bm_width_bytes: i32,
    bm_planes: u16,
    bm_bits_pixel: u16,
    _pad: u32,
    bm_bits: usize,
}

const _: () = assert!(std::mem::size_of::<BITMAP_HEADER>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct BITMAPINFOHEADER {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

const _: () = assert!(std::mem::size_of::<BITMAPINFOHEADER>() == 40);

fn compute_thumbnail_id(key: &str, size: u32) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in key.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ (b as u64).rotate_left(3);
    }
    for &b in &size.to_le_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= (b as u64) << 1;
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&h1.to_le_bytes());
    out[8..].copy_from_slice(&h2.to_le_bytes());
    out
}

unsafe fn create_32bpp_dib(width: i32, height: i32, seed: &[u8; 16]) -> usize {
    let w = width.clamp(1, 512);
    let h = height.clamp(1, 512);
    let bmi = BITMAPINFOHEADER {
        bi_size: 40,
        bi_width: w,
        bi_height: -h, // top-down DIB
        bi_planes: 1,
        bi_bit_count: 32,
        bi_compression: 0, // BI_RGB
        bi_size_image: (w * h * 4) as u32,
        bi_x_pels_per_meter: 0,
        bi_y_pels_per_meter: 0,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm = CreateDIBSection(
        0,
        &bmi as *const BITMAPINFOHEADER as *const u8,
        0,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if hbm != 0 && !bits.is_null() {
        let bits_u8 = bits as *mut u8;
        let pixel: [u8; 4] = [seed[0], seed[1], seed[2], 0xFF];
        let total = (w as usize) * (h as usize);
        for i in 0..total {
            std::ptr::copy_nonoverlapping(pixel.as_ptr(), bits_u8.add(i * 4), 4);
        }
    }
    hbm
}

// ---------------------------------------------------------------------------
// SharedBitmap (ISharedBitmap)
// ---------------------------------------------------------------------------

struct SharedBitmapState {
    hbm: usize,
    alpha: u32,
}

struct SharedBitmapInner {
    state: Mutex<SharedBitmapState>,
}

impl Drop for SharedBitmapInner {
    fn drop(&mut self) {
        let hbm = self.state.lock().unwrap_or_else(|e| e.into_inner()).hbm;
        if hbm != 0 {
            unsafe {
                DeleteObject(hbm);
            }
        }
        unlock_module();
    }
}

type SharedBitmapObj = ComObj<SharedBitmapInner>;
static SHARED_BITMAP_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn sb_qi(
    this: *mut SharedBitmapObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISharedBitmap])
}

unsafe extern "win64" fn sb_get_shared_bitmap(
    this: *mut SharedBitmapObj,
    phbm: *mut usize,
) -> HRESULT {
    if phbm.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(phbm, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let hbm = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).hbm;
    if hbm == 0 {
        return E_FAIL;
    }
    std::ptr::write_unaligned(phbm, hbm);
    S_OK
}

unsafe extern "win64" fn sb_get_size(this: *mut SharedBitmapObj, p_size: *mut SIZE) -> HRESULT {
    if p_size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_size, SIZE::default());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let hbm = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).hbm;
    if hbm == 0 {
        return E_FAIL;
    }
    let mut hdr = BITMAP_HEADER::default();
    if GetObjectW(hbm, 32, &mut hdr as *mut BITMAP_HEADER as *mut u8) == 0 {
        return E_FAIL;
    }
    std::ptr::write_unaligned(
        p_size,
        SIZE { cx: hdr.bm_width, cy: hdr.bm_height.abs() },
    );
    S_OK
}

unsafe extern "win64" fn sb_get_format(this: *mut SharedBitmapObj, pat: *mut u32) -> HRESULT {
    if pat.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let alpha = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).alpha;
    std::ptr::write_unaligned(pat, alpha);
    S_OK
}

unsafe extern "win64" fn sb_initialize_bitmap(
    this: *mut SharedBitmapObj,
    hbm: usize,
    wts_at: u32,
) -> HRESULT {
    if this.is_null() || hbm == 0 {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut st.hbm, hbm);
        st.alpha = wts_at;
        old
    };
    if old != 0 && old != hbm {
        DeleteObject(old);
    }
    S_OK
}

unsafe extern "win64" fn sb_detach(this: *mut SharedBitmapObj, phbm: *mut usize) -> HRESULT {
    if phbm.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(phbm, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let hbm = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.hbm, 0)
    };
    if hbm == 0 {
        return E_FAIL;
    }
    std::ptr::write_unaligned(phbm, hbm);
    S_OK
}

fn shared_bitmap_vtbl() -> *const usize {
    register_vtable_once(&SHARED_BITMAP_VTBL, || {
        [
            sb_qi as *const () as usize,
            com_add_ref::<SharedBitmapInner> as *const () as usize,
            com_release::<SharedBitmapInner> as *const () as usize,
            sb_get_shared_bitmap as *const () as usize,
            sb_get_size as *const () as usize,
            sb_get_format as *const () as usize,
            sb_initialize_bitmap as *const () as usize,
            sb_detach as *const () as usize,
        ]
    })
}

unsafe fn create_shared_bitmap_with(hbm: usize, alpha: u32) -> *mut c_void {
    lock_module();
    ComObj::new(
        shared_bitmap_vtbl(),
        SharedBitmapInner { state: Mutex::new(SharedBitmapState { hbm, alpha }) },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// LocalThumbnailCache (IThumbnailCache + IThumbnailSettings + IThumbnailCachePrimer)
// ---------------------------------------------------------------------------

struct ThumbCacheState {
    context_flags: u32,
    cache: HashMap<[u8; 16], Arc<RetainedCom>>,
}

#[repr(C)]
struct ThumbCacheObj {
    vtbl_cache: *const usize,
    vtbl_settings: *const usize,
    vtbl_primer: *const usize,
    refs: AtomicU32,
    state: Mutex<ThumbCacheState>,
}

static TC_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static TC_SETTINGS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static TC_PRIMER_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

impl ThumbCacheObj {
    unsafe fn from_settings(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_settings);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_primer(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_primer);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn settings_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_settings);
        (this as *mut u8).add(off) as *mut c_void
    }
    unsafe fn primer_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_primer);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IThumbnailCache {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IThumbnailSettings {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::settings_iface(this));
            S_OK
        } else if iid == IID_IThumbnailCachePrimer {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::primer_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let cached: Vec<Arc<RetainedCom>> = {
                let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                st.cache.drain().map(|(_, v)| v).collect()
            };
            drop(cached);
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn shell_item_key(p_shell_item: *mut c_void) -> Option<String> {
    if p_shell_item.is_null() {
        return None;
    }
    for sigdn in [SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY] {
        let mut name_ptr: LPWSTR = std::ptr::null_mut();
        // IShellItem::GetDisplayName is vtable slot 5
        let hr = com_call_slot_raw(
            p_shell_item,
            5,
            &[sigdn as u64, &mut name_ptr as *mut LPWSTR as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        if hr >= 0 && !name_ptr.is_null() {
            let s = strings::from_wide(name_ptr);
            CoTaskMemFree(name_ptr as *mut c_void);
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

unsafe extern "win64" fn tc_qi(
    this: *mut ThumbCacheObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ThumbCacheObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn tc_add_ref(this: *mut ThumbCacheObj) -> u32 {
    ThumbCacheObj::add_ref_impl(this)
}
unsafe extern "win64" fn tc_release(this: *mut ThumbCacheObj) -> u32 {
    ThumbCacheObj::release_impl(this)
}

unsafe extern "win64" fn tc_get_thumbnail(
    this: *mut ThumbCacheObj,
    p_shell_item: *mut c_void,
    cxy_requested: u32,
    flags: u32,
    ppv_thumb: *mut *mut c_void,
    p_out_flags: *mut u32,
    p_thumbnail_id: *mut WTS_THUMBNAILID,
) -> HRESULT {
    write_null_out(ppv_thumb);
    if !p_out_flags.is_null() {
        std::ptr::write_unaligned(p_out_flags, WTS_DEFAULT);
    }
    if this.is_null() || p_shell_item.is_null() || cxy_requested == 0 {
        return E_INVALIDARG;
    }
    let Some(key) = shell_item_key(p_shell_item) else {
        return WTS_E_FAILEDEXTRACTION;
    };
    let id = compute_thumbnail_id(&key, cxy_requested);

    // Check cache first.
    let cached = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.get(&id).cloned()
    };
    if let Some(bmp) = cached {
        if !ppv_thumb.is_null() {
            com_call_add_ref(bmp.ptr());
            std::ptr::write_unaligned(ppv_thumb, bmp.ptr());
        }
        drop(bmp);
        if !p_out_flags.is_null() {
            std::ptr::write_unaligned(p_out_flags, WTS_CACHED);
        }
        if !p_thumbnail_id.is_null() {
            std::ptr::write_unaligned(p_thumbnail_id, WTS_THUMBNAILID { rgb_key: id });
        }
        return S_OK;
    }
    if (flags & WTS_INCACHEONLY) != 0 {
        return WTS_E_FAILEDEXTRACTION;
    }

    let dim = cxy_requested.clamp(16, 256) as i32;
    let hbm = create_32bpp_dib(dim, dim, &id);
    if hbm == 0 {
        return WTS_E_FAILEDEXTRACTION;
    }
    let bmp = create_shared_bitmap_with(hbm, WTSAT_ARGB);

    if (flags & WTS_EXTRACTDONOTCACHE) == 0 {
        com_call_add_ref(bmp);
        let retained = Arc::new(RetainedCom(bmp as usize));
        let old = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.cache.insert(id, retained)
        };
        drop(old);
    }

    if !ppv_thumb.is_null() {
        std::ptr::write_unaligned(ppv_thumb, bmp);
    } else {
        com_call_release(bmp);
    }
    if !p_out_flags.is_null() {
        std::ptr::write_unaligned(p_out_flags, WTS_DEFAULT);
    }
    if !p_thumbnail_id.is_null() {
        std::ptr::write_unaligned(p_thumbnail_id, WTS_THUMBNAILID { rgb_key: id });
    }
    S_OK
}

// Note: WTS_THUMBNAILID is 16 bytes -> passed by hidden pointer on Win64 ABI!
unsafe extern "win64" fn tc_get_thumbnail_by_id(
    this: *mut ThumbCacheObj,
    p_thumbnail_id: *const WTS_THUMBNAILID,
    _cxy_requested: u32,
    ppv_thumb: *mut *mut c_void,
    p_out_flags: *mut u32,
) -> HRESULT {
    write_null_out(ppv_thumb);
    if !p_out_flags.is_null() {
        std::ptr::write_unaligned(p_out_flags, WTS_DEFAULT);
    }
    if this.is_null() || p_thumbnail_id.is_null() {
        return E_INVALIDARG;
    }
    let id = std::ptr::read_unaligned(p_thumbnail_id).rgb_key;
    let cached = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.cache.get(&id).cloned()
    };
    if let Some(bmp) = cached {
        if !ppv_thumb.is_null() {
            com_call_add_ref(bmp.ptr());
            std::ptr::write_unaligned(ppv_thumb, bmp.ptr());
        }
        drop(bmp);
        if !p_out_flags.is_null() {
            std::ptr::write_unaligned(p_out_flags, WTS_CACHED);
        }
        S_OK
    } else {
        WTS_E_FAILEDEXTRACTION
    }
}

unsafe extern "win64" fn tc_settings_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ThumbCacheObj::qi_impl(ThumbCacheObj::from_settings(iface), riid, ppv)
}
unsafe extern "win64" fn tc_settings_add_ref(iface: *mut c_void) -> u32 {
    ThumbCacheObj::add_ref_impl(ThumbCacheObj::from_settings(iface))
}
unsafe extern "win64" fn tc_settings_release(iface: *mut c_void) -> u32 {
    ThumbCacheObj::release_impl(ThumbCacheObj::from_settings(iface))
}
unsafe extern "win64" fn tc_settings_set_context(iface: *mut c_void, dw_context: u32) -> HRESULT {
    let this = ThumbCacheObj::from_settings(iface);
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).context_flags = dw_context;
    S_OK
}

unsafe extern "win64" fn tc_primer_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ThumbCacheObj::qi_impl(ThumbCacheObj::from_primer(iface), riid, ppv)
}
unsafe extern "win64" fn tc_primer_add_ref(iface: *mut c_void) -> u32 {
    ThumbCacheObj::add_ref_impl(ThumbCacheObj::from_primer(iface))
}
unsafe extern "win64" fn tc_primer_release(iface: *mut c_void) -> u32 {
    ThumbCacheObj::release_impl(ThumbCacheObj::from_primer(iface))
}
unsafe extern "win64" fn tc_primer_page_in(
    iface: *mut c_void,
    psi: *mut c_void,
    wts_flags: u32,
    cxy_requested: u32,
) -> HRESULT {
    let this = ThumbCacheObj::from_primer(iface);
    tc_get_thumbnail(
        this,
        psi,
        cxy_requested,
        wts_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

fn tc_vtbl() -> *const usize {
    register_vtable_once(&TC_VTBL, || {
        [
            tc_qi as *const () as usize,
            tc_add_ref as *const () as usize,
            tc_release as *const () as usize,
            tc_get_thumbnail as *const () as usize,
            tc_get_thumbnail_by_id as *const () as usize,
        ]
    })
}

fn tc_settings_vtbl() -> *const usize {
    register_vtable_once(&TC_SETTINGS_VTBL, || {
        [
            tc_settings_qi as *const () as usize,
            tc_settings_add_ref as *const () as usize,
            tc_settings_release as *const () as usize,
            tc_settings_set_context as *const () as usize,
        ]
    })
}

fn tc_primer_vtbl() -> *const usize {
    register_vtable_once(&TC_PRIMER_VTBL, || {
        [
            tc_primer_qi as *const () as usize,
            tc_primer_add_ref as *const () as usize,
            tc_primer_release as *const () as usize,
            tc_primer_page_in as *const () as usize,
        ]
    })
}

unsafe fn create_thumb_cache(
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = Box::into_raw(Box::new(ThumbCacheObj {
        vtbl_cache: tc_vtbl(),
        vtbl_settings: tc_settings_vtbl(),
        vtbl_primer: tc_primer_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ThumbCacheState { context_flags: 0, cache: HashMap::new() }),
    }));
    let hr = ThumbCacheObj::qi_impl(obj, riid, ppv);
    ThumbCacheObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// Class Factory
// ---------------------------------------------------------------------------

enum ThumbClass {
    LocalThumbnailCache,
    SharedBitmap,
}

type ThumbFactoryObj = ComObj<ThumbClass>;
static THUMB_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn thumb_cf_qi(
    this: *mut ThumbFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn thumb_cf_create(
    this: *mut ThumbFactoryObj,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    match (*this).inner {
        ThumbClass::LocalThumbnailCache => create_thumb_cache(outer, riid, ppv),
        ThumbClass::SharedBitmap => {
            if ppv.is_null() {
                return E_POINTER;
            }
            write_null_out(ppv);
            if !outer.is_null() {
                return CLASS_E_NOAGGREGATION;
            }
            let obj = create_shared_bitmap_with(0, WTSAT_UNKNOWN);
            let hr = com_call_qi(obj, riid, ppv);
            com_call_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn thumb_cf_lock(_this: *mut ThumbFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn thumb_cf_vtbl() -> *const usize {
    register_vtable_once(&THUMB_CF_VTBL, || {
        [
            thumb_cf_qi as *const () as usize,
            com_add_ref::<ThumbClass> as *const () as usize,
            com_release::<ThumbClass> as *const () as usize,
            thumb_cf_create as *const () as usize,
            thumb_cf_lock as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_REFS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let kind = if clsid == CLSID_LocalThumbnailCache {
        ThumbClass::LocalThumbnailCache
    } else if clsid == CLSID_SharedBitmap {
        ThumbClass::SharedBitmap
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(thumb_cf_vtbl(), kind);
    let hr = com_call_qi(cf as *mut c_void, riid, ppv);
    com_call_release(cf as *mut c_void);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::SHCreateItemFromParsingName;

    #[test]
    fn thumbcache_extract_cache_hit_and_shared_bitmap() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_LocalThumbnailCache, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut tc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[0, &IID_IThumbnailCache as *const Guid as u64, &mut tc as *mut *mut c_void as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let tmp = std::env::temp_dir().join(format!(
                "win32_thumbcache_test_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).unwrap();
            std::fs::write(tmp.join("sample_thumb.png"), b"fake png bytes").unwrap();
            crate::path::add_mount("T:\\ThumbTest", &tmp);

            let path = strings::to_wide_z("T:\\ThumbTest\\sample_thumb.png");
            let iid_si = crate::com::IID_IShellItem.to_bytes();
            let mut item: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                SHCreateItemFromParsingName(path.as_ptr(), std::ptr::null_mut(), iid_si.as_ptr(), &mut item),
                S_OK
            );

            // WTS_INCACHEONLY misses initially
            let mut thumb: *mut c_void = std::ptr::null_mut();
            let mut out_flags: u32 = 0;
            let mut tid = WTS_THUMBNAILID::default();
            assert_eq!(
                com_call_slot_raw(
                    tc,
                    3,
                    &[
                        item as u64,
                        64,
                        WTS_INCACHEONLY as u64,
                        &mut thumb as *mut *mut c_void as u64,
                        &mut out_flags as *mut u32 as u64,
                        &mut tid as *mut WTS_THUMBNAILID as u64,
                    ]
                )
                .unwrap() as HRESULT,
                WTS_E_FAILEDEXTRACTION
            );
            assert!(thumb.is_null());

            // Fresh extract populates cache and returns valid ISharedBitmap
            assert_eq!(
                com_call_slot_raw(
                    tc,
                    3,
                    &[
                        item as u64,
                        64,
                        0,
                        &mut thumb as *mut *mut c_void as u64,
                        &mut out_flags as *mut u32 as u64,
                        &mut tid as *mut WTS_THUMBNAILID as u64,
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!thumb.is_null());
            assert_eq!(out_flags, WTS_DEFAULT);

            let mut sz = SIZE::default();
            assert_eq!(
                com_call_slot_raw(thumb, 4, &[&mut sz as *mut SIZE as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(sz.cx, 64);
            assert_eq!(sz.cy, 64);

            let mut fmt: u32 = 0;
            assert_eq!(
                com_call_slot_raw(thumb, 5, &[&mut fmt as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(fmt, WTSAT_ARGB);
            com_call_release(thumb);

            // Second lookup via GetThumbnailByID hits cache
            let mut thumb2: *mut c_void = std::ptr::null_mut();
            let mut flags2: u32 = 0;
            assert_eq!(
                com_call_slot_raw(
                    tc,
                    4,
                    &[
                        &tid as *const WTS_THUMBNAILID as u64,
                        64,
                        &mut thumb2 as *mut *mut c_void as u64,
                        &mut flags2 as *mut u32 as u64,
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert!(!thumb2.is_null());
            assert_eq!(flags2, WTS_CACHED);
            com_call_release(thumb2);

            // IThumbnailSettings::SetContext
            let mut settings: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(tc, &IID_IThumbnailSettings, &mut settings), S_OK);
            assert_eq!(com_call_slot_raw(settings, 3, &[0x2]).unwrap() as HRESULT, S_OK);
            com_call_release(settings);

            com_call_release(item);
            com_call_release(tc);
            let _ = std::fs::remove_dir_all(&tmp);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
