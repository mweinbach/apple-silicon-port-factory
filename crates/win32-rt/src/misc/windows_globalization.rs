// Ported from Wine 11.23 dlls/windows.globalization/ (LGPL-2.1-or-later)
//! windows.globalization.dll: WinRT `Windows.Globalization.Language` (`ILanguageFactory`,
//! `ILanguageStatics`, `ILanguage`, `ILanguage2`), `Windows.Globalization.GeographicRegion`,
//! `Windows.Globalization.ApplicationLanguages`, and
//! `Windows.System.UserProfile.GlobalizationPreferences` (`IGlobalizationPreferencesStatics`),
//! with full `IVectorView<HSTRING>` / `IIterable<HSTRING>` / `IIterator<HSTRING>`.

use crate::com::{
    com_add_ref, com_call_qi, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable,
    IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllCanUnloadNow"),
    (2, "DllGetActivationFactory"),
    (3, "DllGetClassObject"),
];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;

const RC_GLOBALIZATION_PREFERENCES: &str = "Windows.System.UserProfile.GlobalizationPreferences";
const RC_LANGUAGE: &str = "Windows.Globalization.Language";
const RC_GEOGRAPHIC_REGION: &str = "Windows.Globalization.GeographicRegion";
const RC_APPLICATION_LANGUAGES: &str = "Windows.Globalization.ApplicationLanguages";

// Exact WinRT IIDs from Wine 11.23 IDLs
pub(crate) const IID_IGlobalizationPreferencesStatics: Guid =
    guid("01bf4326-ed37-4e96-b0e9-c1340d1ea158");
pub(crate) const IID_ILanguageFactory: Guid = guid("9b0252ac-0c27-44f8-b792-9793fb66c63e");
pub(crate) const IID_ILanguageStatics: Guid = guid("b23cd557-0865-46d4-89b8-d59be8990f0d");
pub(crate) const IID_ILanguage: Guid = guid("ea79a752-f7c2-4265-b1bd-c4dec4e4f080");
pub(crate) const IID_ILanguage2: Guid = guid("6a47e5b5-d94d-4886-a404-a5a5b9d5b494");
pub(crate) const IID_IGeographicRegionFactory: Guid =
    guid("53425270-77b4-426b-859f-81e19d512546");
pub(crate) const IID_IGeographicRegion: Guid = guid("01e9a621-4a64-4ed9-954f-9edeb07bd903");
pub(crate) const IID_IApplicationLanguagesStatics: Guid =
    guid("75b40847-0a4c-4a92-9565-fd63c95f7aed");

// Parameterized IIDs (UUIDv5) for HSTRING collections
pub(crate) const IID_IVectorView_HSTRING: Guid = guid("2f13c006-a03a-5f69-b090-75a43e33423e");
pub(crate) const IID_IIterable_HSTRING: Guid = guid("e2fcc7c1-3bfc-5a0b-b2b0-72e769d1cb7e");
pub(crate) const IID_IIterator_HSTRING: Guid = guid("8c304ebb-6615-50a4-8829-879ecd443236");

static PRIMARY_LANG_OVERRIDE: Mutex<String> = Mutex::new(String::new());

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

/// Detect the system BCP-47 locale tag from POSIX environment, defaulting to `"en-US"`.
pub(crate) fn system_locale_tag() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.split('.').next().unwrap_or("").split('@').next().unwrap_or("");
            if trimmed.is_empty() || trimmed == "C" || trimmed == "POSIX" {
                continue;
            }
            let normalized = trimmed.replace('_', "-");
            if is_well_formed_bcp47(&normalized) {
                return canonicalize_bcp47(&normalized);
            }
        }
    }
    "en-US".to_string()
}

fn system_region_code() -> String {
    let loc = system_locale_tag();
    for part in loc.split('-').skip(1) {
        if part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            return part.to_ascii_uppercase();
        }
    }
    "US".to_string()
}

/// Validate a BCP-47 language tag (RFC 5646 structural check).
pub(crate) fn is_well_formed_bcp47(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 85 {
        return false;
    }
    let mut parts = tag.split('-');
    let first = match parts.next() {
        Some(p) => p,
        None => return false,
    };
    if first == "x" || first == "X" {
        let mut count = 0usize;
        for p in parts {
            if p.is_empty() || p.len() > 8 || !p.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return false;
            }
            count += 1;
        }
        return count > 0;
    }
    if !(2..=8).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let mut in_extension = false;
    let mut need_ext_subtag = false;
    for sub in parts {
        if sub.is_empty() || sub.len() > 8 || !sub.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return false;
        }
        if sub.len() == 1 {
            if need_ext_subtag {
                return false;
            }
            in_extension = true;
            need_ext_subtag = true;
            continue;
        }
        if in_extension {
            need_ext_subtag = false;
        }
    }
    !need_ext_subtag
}

fn canonicalize_bcp47(tag: &str) -> String {
    let parts: Vec<&str> = tag.split('-').collect();
    let mut out = Vec::with_capacity(parts.len());
    let mut in_ext = false;
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            out.push(p.to_ascii_lowercase());
        } else if p.len() == 1 {
            in_ext = true;
            out.push(p.to_ascii_lowercase());
        } else if !in_ext && p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic()) {
            let mut s = p.to_ascii_lowercase();
            if let Some(first) = s.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            out.push(s);
        } else if !in_ext && p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic()) {
            out.push(p.to_ascii_uppercase());
        } else {
            out.push(p.to_ascii_lowercase());
        }
    }
    out.join("-")
}

fn script_for_language(tag: &str) -> &'static str {
    let lower = tag.to_ascii_lowercase();
    for part in lower.split('-').skip(1) {
        match part {
            "latn" => return "Latn",
            "cyrl" => return "Cyrl",
            "arab" => return "Arab",
            "hebr" => return "Hebr",
            "hans" => return "Hans",
            "hant" => return "Hant",
            "jpan" => return "Jpan",
            "kore" => return "Kore",
            "grek" => return "Grek",
            "deva" => return "Deva",
            "thai" => return "Thai",
            _ => {}
        }
    }
    let primary = lower.split('-').next().unwrap_or("en");
    match primary {
        "ru" | "uk" | "bg" | "sr" | "be" => "Cyrl",
        "ar" | "fa" | "ur" => "Arab",
        "he" | "iw" => "Hebr",
        "ja" => "Jpan",
        "ko" => "Kore",
        "zh" => {
            if lower.contains("-tw") || lower.contains("-hk") || lower.contains("-mo") {
                "Hant"
            } else {
                "Hans"
            }
        }
        "el" => "Grek",
        "hi" | "mr" => "Deva",
        "th" => "Thai",
        _ => "Latn",
    }
}

fn is_rtl_language(tag: &str) -> bool {
    let primary = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
    matches!(primary.as_str(), "ar" | "he" | "iw" | "fa" | "ur" | "yi" | "dv" | "ps")
}

fn language_display_name(tag: &str) -> String {
    let primary = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
    let name = match primary.as_str() {
        "en" => "English",
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "ja" => "Japanese",
        "ko" => "Korean",
        "zh" => "Chinese",
        "ru" => "Russian",
        "pl" => "Polish",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "ar" => "Arabic",
        "he" => "Hebrew",
        _ => return tag.to_string(),
    };
    name.to_string()
}

struct RegionInfo {
    code2: &'static str,
    code3: &'static str,
    num: &'static str,
    name: &'static str,
    currency: &'static str,
}

fn lookup_region(code: &str) -> Option<RegionInfo> {
    let up = code.to_ascii_uppercase();
    let info = match up.as_str() {
        "US" | "USA" | "840" => RegionInfo {
            code2: "US",
            code3: "USA",
            num: "840",
            name: "United States",
            currency: "USD",
        },
        "GB" | "GBR" | "826" => RegionInfo {
            code2: "GB",
            code3: "GBR",
            num: "826",
            name: "United Kingdom",
            currency: "GBP",
        },
        "CA" | "CAN" | "124" => RegionInfo {
            code2: "CA",
            code3: "CAN",
            num: "124",
            name: "Canada",
            currency: "CAD",
        },
        "DE" | "DEU" | "276" => RegionInfo {
            code2: "DE",
            code3: "DEU",
            num: "276",
            name: "Germany",
            currency: "EUR",
        },
        "FR" | "FRA" | "250" => RegionInfo {
            code2: "FR",
            code3: "FRA",
            num: "250",
            name: "France",
            currency: "EUR",
        },
        "JP" | "JPN" | "392" => RegionInfo {
            code2: "JP",
            code3: "JPN",
            num: "392",
            name: "Japan",
            currency: "JPY",
        },
        "KR" | "KOR" | "410" => RegionInfo {
            code2: "KR",
            code3: "KOR",
            num: "410",
            name: "Korea",
            currency: "KRW",
        },
        "CN" | "CHN" | "156" => RegionInfo {
            code2: "CN",
            code3: "CHN",
            num: "156",
            name: "China",
            currency: "CNY",
        },
        "AU" | "AUS" | "036" => RegionInfo {
            code2: "AU",
            code3: "AUS",
            num: "036",
            name: "Australia",
            currency: "AUD",
        },
        "BR" | "BRA" | "076" => RegionInfo {
            code2: "BR",
            code3: "BRA",
            num: "076",
            name: "Brazil",
            currency: "BRL",
        },
        "FI" | "FIN" | "246" => RegionInfo {
            code2: "FI",
            code3: "FIN",
            num: "246",
            name: "Finland",
            currency: "EUR",
        },
        _ => return None,
    };
    Some(info)
}

// ============================================================================
// IVectorView<HSTRING> / IIterable<HSTRING> / IIterator<HSTRING>
// ============================================================================

struct HStringIterData {
    items: Vec<String>,
    index: AtomicU32,
}

static HSTRING_ITER_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn hs_iter_qi(
    this: *mut ComObj<HStringIterData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IIterator_HSTRING])
}
unsafe extern "win64" fn hs_iter_get_iids(
    _this: *mut ComObj<HStringIterData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IIterator_HSTRING])
}
unsafe extern "win64" fn hs_iter_get_class_name(
    _this: *mut ComObj<HStringIterData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IIterator`1<String>")
}
unsafe extern "win64" fn hs_iter_get_trust_level(
    _this: *mut ComObj<HStringIterData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hs_iter_get_current(
    this: *mut ComObj<HStringIterData>,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let d = ComObj::inner(this);
    let idx = d.index.load(Ordering::Relaxed) as usize;
    match d.items.get(idx) {
        Some(s) => write_hstring(out, s),
        None => {
            std::ptr::write_unaligned(out, 0);
            E_BOUNDS
        }
    }
}
unsafe extern "win64" fn hs_iter_get_has_current(
    this: *mut ComObj<HStringIterData>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let d = ComObj::inner(this);
    let has = (d.index.load(Ordering::Relaxed) as usize) < d.items.len();
    std::ptr::write_unaligned(out, u8::from(has));
    S_OK
}
unsafe extern "win64" fn hs_iter_move_next(
    this: *mut ComObj<HStringIterData>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let d = ComObj::inner(this);
    let cur = d.index.load(Ordering::Relaxed) as usize;
    let next = (cur + 1).min(d.items.len());
    d.index.store(next as u32, Ordering::Relaxed);
    std::ptr::write_unaligned(out, u8::from(next < d.items.len()));
    S_OK
}
unsafe extern "win64" fn hs_iter_get_many(
    this: *mut ComObj<HStringIterData>,
    cap: u32,
    items: *mut usize,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let d = ComObj::inner(this);
    let start = d.index.load(Ordering::Relaxed) as usize;
    let avail = d.items.len().saturating_sub(start);
    let n = avail.min(cap as usize);
    if !items.is_null() {
        for i in 0..n {
            let hs = rust_to_hstring(&d.items[start + i]).unwrap_or(0);
            std::ptr::write_unaligned(items.add(i), hs);
        }
    }
    d.index.store((start + n) as u32, Ordering::Relaxed);
    std::ptr::write_unaligned(out, n as u32);
    S_OK
}

unsafe fn create_hstring_iterator(items: Vec<String>) -> *mut c_void {
    let vtbl = register_vtable_once(&HSTRING_ITER_VTBL, || {
        [
            hs_iter_qi as *const () as usize,
            com_add_ref::<HStringIterData> as *const () as usize,
            com_release::<HStringIterData> as *const () as usize,
            hs_iter_get_iids as *const () as usize,
            hs_iter_get_class_name as *const () as usize,
            hs_iter_get_trust_level as *const () as usize,
            hs_iter_get_current as *const () as usize,
            hs_iter_get_has_current as *const () as usize,
            hs_iter_move_next as *const () as usize,
            hs_iter_get_many as *const () as usize,
        ]
    });
    ComObj::new(vtbl, HStringIterData { items, index: AtomicU32::new(0) }) as *mut c_void
}

#[repr(C)]
struct HStringVectorViewObj {
    vtbl_vec: *const usize,
    vtbl_iterable: *const usize,
    refcount: AtomicU32,
    items: Vec<String>,
}

static HS_VEC_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static HS_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl HStringVectorViewObj {
    unsafe fn from_vec(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_iterable(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_iterable)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IVectorView_HSTRING
        {
            std::ptr::addr_of_mut!((*this).vtbl_vec) as *mut c_void
        } else if iid == IID_IIterable_HSTRING {
            std::ptr::addr_of_mut!((*this).vtbl_iterable) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn hs_vec_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    HStringVectorViewObj::qi_impl(HStringVectorViewObj::from_vec(this), riid, ppv)
}
unsafe extern "win64" fn hs_vec_add_ref(this: *mut c_void) -> u32 {
    (*HStringVectorViewObj::from_vec(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn hs_vec_release(this: *mut c_void) -> u32 {
    HStringVectorViewObj::release_impl(HStringVectorViewObj::from_vec(this))
}
unsafe extern "win64" fn hs_vec_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IVectorView_HSTRING, IID_IIterable_HSTRING])
}
unsafe extern "win64" fn hs_vec_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IVectorView`1<String>")
}
unsafe extern "win64" fn hs_vec_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hs_vec_get_at(
    this: *mut c_void,
    index: u32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*HStringVectorViewObj::from_vec(this);
    match obj.items.get(index as usize) {
        Some(s) => write_hstring(out, s),
        None => {
            std::ptr::write_unaligned(out, 0);
            E_BOUNDS
        }
    }
}
unsafe extern "win64" fn hs_vec_get_size(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*HStringVectorViewObj::from_vec(this);
    std::ptr::write_unaligned(out, obj.items.len() as u32);
    S_OK
}
unsafe extern "win64" fn hs_vec_index_of(
    this: *mut c_void,
    value: usize,
    out_idx: *mut u32,
    out_found: *mut u8,
) -> HRESULT {
    let needle = hstring_to_rust(value);
    let obj = &*HStringVectorViewObj::from_vec(this);
    match obj.items.iter().position(|s| s == &needle) {
        Some(idx) => {
            if !out_idx.is_null() {
                std::ptr::write_unaligned(out_idx, idx as u32);
            }
            if !out_found.is_null() {
                std::ptr::write_unaligned(out_found, 1);
            }
        }
        None => {
            if !out_idx.is_null() {
                std::ptr::write_unaligned(out_idx, 0);
            }
            if !out_found.is_null() {
                std::ptr::write_unaligned(out_found, 0);
            }
        }
    }
    S_OK
}
unsafe extern "win64" fn hs_vec_get_many(
    this: *mut c_void,
    start: u32,
    cap: u32,
    items: *mut usize,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*HStringVectorViewObj::from_vec(this);
    let s = start as usize;
    let avail = obj.items.len().saturating_sub(s);
    let n = avail.min(cap as usize);
    if !items.is_null() {
        for i in 0..n {
            let hs = rust_to_hstring(&obj.items[s + i]).unwrap_or(0);
            std::ptr::write_unaligned(items.add(i), hs);
        }
    }
    std::ptr::write_unaligned(out, n as u32);
    S_OK
}

unsafe extern "win64" fn hs_iterable_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    HStringVectorViewObj::qi_impl(HStringVectorViewObj::from_iterable(this), riid, ppv)
}
unsafe extern "win64" fn hs_iterable_add_ref(this: *mut c_void) -> u32 {
    (*HStringVectorViewObj::from_iterable(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn hs_iterable_release(this: *mut c_void) -> u32 {
    HStringVectorViewObj::release_impl(HStringVectorViewObj::from_iterable(this))
}
unsafe extern "win64" fn hs_iterable_first(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*HStringVectorViewObj::from_iterable(this);
    std::ptr::write_unaligned(out, create_hstring_iterator(obj.items.clone()));
    S_OK
}

pub(crate) unsafe fn create_hstring_vector_view(items: Vec<String>) -> *mut c_void {
    let vtbl_vec = register_vtable_once(&HS_VEC_VTBL, || {
        [
            hs_vec_qi as *const () as usize,
            hs_vec_add_ref as *const () as usize,
            hs_vec_release as *const () as usize,
            hs_vec_get_iids as *const () as usize,
            hs_vec_get_class_name as *const () as usize,
            hs_vec_get_trust_level as *const () as usize,
            hs_vec_get_at as *const () as usize,
            hs_vec_get_size as *const () as usize,
            hs_vec_index_of as *const () as usize,
            hs_vec_get_many as *const () as usize,
        ]
    });
    let vtbl_iterable = register_vtable_once(&HS_ITERABLE_VTBL, || {
        [
            hs_iterable_qi as *const () as usize,
            hs_iterable_add_ref as *const () as usize,
            hs_iterable_release as *const () as usize,
            hs_vec_get_iids as *const () as usize,
            hs_vec_get_class_name as *const () as usize,
            hs_vec_get_trust_level as *const () as usize,
            hs_iterable_first as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(HStringVectorViewObj {
        vtbl_vec,
        vtbl_iterable,
        refcount: AtomicU32::new(1),
        items,
    })) as *mut c_void
}

// ============================================================================
// Language (ILanguage + ILanguage2)
// ============================================================================

#[repr(C)]
struct LanguageObj {
    vtbl_lang: *const usize,
    vtbl_lang2: *const usize,
    refcount: AtomicU32,
    tag: String,
}

static LANG_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static LANG2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl LanguageObj {
    unsafe fn from_lang(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_lang2(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_lang2)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_ILanguage
        {
            std::ptr::addr_of_mut!((*this).vtbl_lang) as *mut c_void
        } else if iid == IID_ILanguage2 {
            std::ptr::addr_of_mut!((*this).vtbl_lang2) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn lang_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LanguageObj::qi_impl(LanguageObj::from_lang(this), riid, ppv)
}
unsafe extern "win64" fn lang_add_ref(this: *mut c_void) -> u32 {
    (*LanguageObj::from_lang(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn lang_release(this: *mut c_void) -> u32 {
    LanguageObj::release_impl(LanguageObj::from_lang(this))
}
unsafe extern "win64" fn lang_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_ILanguage, IID_ILanguage2])
}
unsafe extern "win64" fn lang_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_LANGUAGE)
}
unsafe extern "win64" fn lang_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn lang_get_tag(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*LanguageObj::from_lang(this);
    write_hstring(out, &obj.tag)
}
unsafe extern "win64" fn lang_get_display_name(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*LanguageObj::from_lang(this);
    write_hstring(out, &language_display_name(&obj.tag))
}
unsafe extern "win64" fn lang_get_native_name(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*LanguageObj::from_lang(this);
    write_hstring(out, &language_display_name(&obj.tag))
}
unsafe extern "win64" fn lang_get_script(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*LanguageObj::from_lang(this);
    write_hstring(out, script_for_language(&obj.tag))
}

unsafe extern "win64" fn lang2_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LanguageObj::qi_impl(LanguageObj::from_lang2(this), riid, ppv)
}
unsafe extern "win64" fn lang2_add_ref(this: *mut c_void) -> u32 {
    (*LanguageObj::from_lang2(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn lang2_release(this: *mut c_void) -> u32 {
    LanguageObj::release_impl(LanguageObj::from_lang2(this))
}
unsafe extern "win64" fn lang2_get_layout_direction(this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*LanguageObj::from_lang2(this);
    let dir = if is_rtl_language(&obj.tag) { 1 } else { 0 };
    std::ptr::write_unaligned(out, dir);
    S_OK
}

pub(crate) unsafe fn create_language(tag: &str) -> *mut c_void {
    let vtbl_lang = register_vtable_once(&LANG_VTBL, || {
        [
            lang_qi as *const () as usize,
            lang_add_ref as *const () as usize,
            lang_release as *const () as usize,
            lang_get_iids as *const () as usize,
            lang_get_class_name as *const () as usize,
            lang_get_trust_level as *const () as usize,
            lang_get_tag as *const () as usize,
            lang_get_display_name as *const () as usize,
            lang_get_native_name as *const () as usize,
            lang_get_script as *const () as usize,
        ]
    });
    let vtbl_lang2 = register_vtable_once(&LANG2_VTBL, || {
        [
            lang2_qi as *const () as usize,
            lang2_add_ref as *const () as usize,
            lang2_release as *const () as usize,
            lang_get_iids as *const () as usize,
            lang_get_class_name as *const () as usize,
            lang_get_trust_level as *const () as usize,
            lang2_get_layout_direction as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(LanguageObj {
        vtbl_lang,
        vtbl_lang2,
        refcount: AtomicU32::new(1),
        tag: canonicalize_bcp47(tag),
    })) as *mut c_void
}

// ============================================================================
// Language Activation Factory (IActivationFactory + ILanguageFactory + ILanguageStatics)
// ============================================================================

#[repr(C)]
struct LanguageFactoryObj {
    vtbl_activation: *const usize,
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refcount: AtomicU32,
}

static LF_ACT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static LF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static LF_STAT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static LF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl LanguageFactoryObj {
    unsafe fn from_act(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_fac(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_factory)) as *mut Self
    }
    unsafe fn from_stat(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_activation) as *mut c_void
        } else if iid == IID_ILanguageFactory {
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_ILanguageStatics {
            std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn lf_act_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LanguageFactoryObj::qi_impl(LanguageFactoryObj::from_act(this), riid, ppv)
}
unsafe extern "win64" fn lf_act_add_ref(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_act(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn lf_act_release(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_act(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn lf_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_ILanguageFactory, IID_ILanguageStatics],
    )
}
unsafe extern "win64" fn lf_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_LANGUAGE)
}
unsafe extern "win64" fn lf_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn lf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn lf_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LanguageFactoryObj::qi_impl(LanguageFactoryObj::from_fac(this), riid, ppv)
}
unsafe extern "win64" fn lf_fac_add_ref(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_fac(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn lf_fac_release(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_fac(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn lf_create_language(
    _this: *mut c_void,
    tag: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let tag_str = hstring_to_rust(tag);
    if !is_well_formed_bcp47(&tag_str) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, create_language(&tag_str));
    S_OK
}

unsafe extern "win64" fn lf_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LanguageFactoryObj::qi_impl(LanguageFactoryObj::from_stat(this), riid, ppv)
}
unsafe extern "win64" fn lf_stat_add_ref(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_stat(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn lf_stat_release(this: *mut c_void) -> u32 {
    (*LanguageFactoryObj::from_stat(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn lf_is_well_formed(
    _this: *mut c_void,
    tag: usize,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = hstring_to_rust(tag);
    std::ptr::write_unaligned(out, u8::from(is_well_formed_bcp47(&s)));
    S_OK
}
unsafe extern "win64" fn lf_get_current_input_method_language_tag(
    _this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &system_locale_tag())
}

fn language_factory_instance() -> *mut c_void {
    *LF_SINGLETON.get_or_init(|| {
        let vtbl_a = register_vtable_once(&LF_ACT_VTBL, || {
            [
                lf_act_qi as *const () as usize,
                lf_act_add_ref as *const () as usize,
                lf_act_release as *const () as usize,
                lf_get_iids as *const () as usize,
                lf_get_class_name as *const () as usize,
                lf_get_trust_level as *const () as usize,
                lf_activate as *const () as usize,
            ]
        });
        let vtbl_f = register_vtable_once(&LF_FAC_VTBL, || {
            [
                lf_fac_qi as *const () as usize,
                lf_fac_add_ref as *const () as usize,
                lf_fac_release as *const () as usize,
                lf_get_iids as *const () as usize,
                lf_get_class_name as *const () as usize,
                lf_get_trust_level as *const () as usize,
                lf_create_language as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&LF_STAT_VTBL, || {
            [
                lf_stat_qi as *const () as usize,
                lf_stat_add_ref as *const () as usize,
                lf_stat_release as *const () as usize,
                lf_get_iids as *const () as usize,
                lf_get_class_name as *const () as usize,
                lf_get_trust_level as *const () as usize,
                lf_is_well_formed as *const () as usize,
                lf_get_current_input_method_language_tag as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(LanguageFactoryObj {
            vtbl_activation: vtbl_a,
            vtbl_factory: vtbl_f,
            vtbl_statics: vtbl_s,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// GlobalizationPreferences (IGlobalizationPreferencesStatics)
// ============================================================================

#[repr(C)]
struct GlobPrefFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refcount: AtomicU32,
}

static GP_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GP_STAT_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
static GP_SINGLETON: OnceLock<usize> = OnceLock::new();

impl GlobPrefFactoryObj {
    unsafe fn from_fac(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_stat(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_IGlobalizationPreferencesStatics {
            std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn gp_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    GlobPrefFactoryObj::qi_impl(GlobPrefFactoryObj::from_fac(this), riid, ppv)
}
unsafe extern "win64" fn gp_fac_add_ref(this: *mut c_void) -> u32 {
    (*GlobPrefFactoryObj::from_fac(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn gp_fac_release(this: *mut c_void) -> u32 {
    (*GlobPrefFactoryObj::from_fac(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn gp_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IGlobalizationPreferencesStatics])
}
unsafe extern "win64" fn gp_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_GLOBALIZATION_PREFERENCES)
}
unsafe extern "win64" fn gp_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn gp_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn gp_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    GlobPrefFactoryObj::qi_impl(GlobPrefFactoryObj::from_stat(this), riid, ppv)
}
unsafe extern "win64" fn gp_stat_add_ref(this: *mut c_void) -> u32 {
    (*GlobPrefFactoryObj::from_stat(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn gp_stat_release(this: *mut c_void) -> u32 {
    (*GlobPrefFactoryObj::from_stat(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn gp_get_calendars(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        create_hstring_vector_view(vec!["GregorianCalendar".to_string()]),
    );
    S_OK
}
unsafe extern "win64" fn gp_get_clocks(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        create_hstring_vector_view(vec!["12HourClock".to_string()]),
    );
    S_OK
}
unsafe extern "win64" fn gp_get_currencies(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let region = system_region_code();
    let curr = lookup_region(&region).map(|r| r.currency).unwrap_or("USD");
    std::ptr::write_unaligned(out, create_hstring_vector_view(vec![curr.to_string()]));
    S_OK
}
unsafe extern "win64" fn gp_get_languages(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_hstring_vector_view(vec![system_locale_tag()]));
    S_OK
}
unsafe extern "win64" fn gp_get_home_geographic_region(
    _this: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &system_region_code())
}
unsafe extern "win64" fn gp_get_week_starts_on(_this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

fn glob_pref_factory_instance() -> *mut c_void {
    *GP_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&GP_FAC_VTBL, || {
            [
                gp_fac_qi as *const () as usize,
                gp_fac_add_ref as *const () as usize,
                gp_fac_release as *const () as usize,
                gp_get_iids as *const () as usize,
                gp_get_class_name as *const () as usize,
                gp_get_trust_level as *const () as usize,
                gp_activate as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&GP_STAT_VTBL, || {
            [
                gp_stat_qi as *const () as usize,
                gp_stat_add_ref as *const () as usize,
                gp_stat_release as *const () as usize,
                gp_get_iids as *const () as usize,
                gp_get_class_name as *const () as usize,
                gp_get_trust_level as *const () as usize,
                gp_get_calendars as *const () as usize,
                gp_get_clocks as *const () as usize,
                gp_get_currencies as *const () as usize,
                gp_get_languages as *const () as usize,
                gp_get_home_geographic_region as *const () as usize,
                gp_get_week_starts_on as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(GlobPrefFactoryObj {
            vtbl_factory: vtbl_f,
            vtbl_statics: vtbl_s,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// GeographicRegion (IGeographicRegion + IGeographicRegionFactory)
// ============================================================================

struct GeoRegionData {
    code: String,
    code2: String,
    code3: String,
    num: String,
    display_name: String,
    currency: String,
}

static GEO_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

unsafe extern "win64" fn geo_qi(
    this: *mut ComObj<GeoRegionData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IGeographicRegion])
}
unsafe extern "win64" fn geo_get_iids(
    _this: *mut ComObj<GeoRegionData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IGeographicRegion])
}
unsafe extern "win64" fn geo_get_class_name(
    _this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_GEOGRAPHIC_REGION)
}
unsafe extern "win64" fn geo_get_trust_level(
    _this: *mut ComObj<GeoRegionData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn geo_get_code(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).code)
}
unsafe extern "win64" fn geo_get_code_two_letter(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).code2)
}
unsafe extern "win64" fn geo_get_code_three_letter(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).code3)
}
unsafe extern "win64" fn geo_get_code_three_digit(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).num)
}
unsafe extern "win64" fn geo_get_display_name(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).display_name)
}
unsafe extern "win64" fn geo_get_native_name(
    this: *mut ComObj<GeoRegionData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).display_name)
}
unsafe extern "win64" fn geo_get_currencies_in_use(
    this: *mut ComObj<GeoRegionData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        create_hstring_vector_view(vec![ComObj::inner(this).currency.clone()]),
    );
    S_OK
}

unsafe fn create_geo_region(code: &str) -> Result<*mut c_void, HRESULT> {
    let up = code.to_ascii_uppercase();
    let valid_shape = (up.len() == 2 && up.bytes().all(|b| b.is_ascii_alphabetic()))
        || (up.len() == 3 && up.bytes().all(|b| b.is_ascii_alphanumeric()));
    if !valid_shape {
        return Err(E_INVALIDARG);
    }
    let data = if let Some(info) = lookup_region(&up) {
        GeoRegionData {
            code: info.code2.to_string(),
            code2: info.code2.to_string(),
            code3: info.code3.to_string(),
            num: info.num.to_string(),
            display_name: info.name.to_string(),
            currency: info.currency.to_string(),
        }
    } else {
        GeoRegionData {
            code: up.clone(),
            code2: if up.len() == 2 { up.clone() } else { String::new() },
            code3: if up.len() == 3 { up.clone() } else { String::new() },
            num: "000".to_string(),
            display_name: up,
            currency: "USD".to_string(),
        }
    };
    let vtbl = register_vtable_once(&GEO_VTBL, || {
        [
            geo_qi as *const () as usize,
            com_add_ref::<GeoRegionData> as *const () as usize,
            com_release::<GeoRegionData> as *const () as usize,
            geo_get_iids as *const () as usize,
            geo_get_class_name as *const () as usize,
            geo_get_trust_level as *const () as usize,
            geo_get_code as *const () as usize,
            geo_get_code_two_letter as *const () as usize,
            geo_get_code_three_letter as *const () as usize,
            geo_get_code_three_digit as *const () as usize,
            geo_get_display_name as *const () as usize,
            geo_get_native_name as *const () as usize,
            geo_get_currencies_in_use as *const () as usize,
        ]
    });
    Ok(ComObj::new(vtbl, data) as *mut c_void)
}

#[repr(C)]
struct GeoFactoryObj {
    vtbl_act: *const usize,
    vtbl_fac: *const usize,
    refcount: AtomicU32,
}

static GEO_ACT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GEO_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GEO_SINGLETON: OnceLock<usize> = OnceLock::new();

impl GeoFactoryObj {
    unsafe fn from_act(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_fac(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_fac)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_act) as *mut c_void
        } else if iid == IID_IGeographicRegionFactory {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn geo_act_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    GeoFactoryObj::qi_impl(GeoFactoryObj::from_act(this), riid, ppv)
}
unsafe extern "win64" fn geo_act_add_ref(this: *mut c_void) -> u32 {
    (*GeoFactoryObj::from_act(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn geo_act_release(this: *mut c_void) -> u32 {
    (*GeoFactoryObj::from_act(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn geo_fac_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IGeographicRegionFactory])
}
unsafe extern "win64" fn geo_fac_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_GEOGRAPHIC_REGION)
}
unsafe extern "win64" fn geo_fac_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn geo_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match create_geo_region(&system_region_code()) {
        Ok(p) => {
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn geo_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    GeoFactoryObj::qi_impl(GeoFactoryObj::from_fac(this), riid, ppv)
}
unsafe extern "win64" fn geo_fac_add_ref(this: *mut c_void) -> u32 {
    (*GeoFactoryObj::from_fac(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn geo_fac_release(this: *mut c_void) -> u32 {
    (*GeoFactoryObj::from_fac(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn geo_create_region(
    _this: *mut c_void,
    code: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let code_s = hstring_to_rust(code);
    match create_geo_region(&code_s) {
        Ok(p) => {
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn geo_factory_instance() -> *mut c_void {
    *GEO_SINGLETON.get_or_init(|| {
        let vtbl_a = register_vtable_once(&GEO_ACT_VTBL, || {
            [
                geo_act_qi as *const () as usize,
                geo_act_add_ref as *const () as usize,
                geo_act_release as *const () as usize,
                geo_fac_get_iids as *const () as usize,
                geo_fac_get_class_name as *const () as usize,
                geo_fac_get_trust_level as *const () as usize,
                geo_activate as *const () as usize,
            ]
        });
        let vtbl_f = register_vtable_once(&GEO_FAC_VTBL, || {
            [
                geo_fac_qi as *const () as usize,
                geo_fac_add_ref as *const () as usize,
                geo_fac_release as *const () as usize,
                geo_fac_get_iids as *const () as usize,
                geo_fac_get_class_name as *const () as usize,
                geo_fac_get_trust_level as *const () as usize,
                geo_create_region as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(GeoFactoryObj {
            vtbl_act: vtbl_a,
            vtbl_fac: vtbl_f,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// ApplicationLanguages (IApplicationLanguagesStatics)
// ============================================================================

#[repr(C)]
struct AppLangFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static AL_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static AL_STAT_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static AL_SINGLETON: OnceLock<usize> = OnceLock::new();

impl AppLangFactoryObj {
    unsafe fn from_fac(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_stat(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_stat)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IApplicationLanguagesStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn al_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AppLangFactoryObj::qi_impl(AppLangFactoryObj::from_fac(this), riid, ppv)
}
unsafe extern "win64" fn al_fac_add_ref(this: *mut c_void) -> u32 {
    (*AppLangFactoryObj::from_fac(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn al_fac_release(this: *mut c_void) -> u32 {
    (*AppLangFactoryObj::from_fac(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn al_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IApplicationLanguagesStatics])
}
unsafe extern "win64" fn al_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_APPLICATION_LANGUAGES)
}
unsafe extern "win64" fn al_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn al_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn al_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AppLangFactoryObj::qi_impl(AppLangFactoryObj::from_stat(this), riid, ppv)
}
unsafe extern "win64" fn al_stat_add_ref(this: *mut c_void) -> u32 {
    (*AppLangFactoryObj::from_stat(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn al_stat_release(this: *mut c_void) -> u32 {
    (*AppLangFactoryObj::from_stat(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn al_get_primary_override(_this: *mut c_void, out: *mut usize) -> HRESULT {
    let val = PRIMARY_LANG_OVERRIDE.lock().unwrap().clone();
    write_hstring(out, &val)
}
unsafe extern "win64" fn al_put_primary_override(_this: *mut c_void, value: usize) -> HRESULT {
    let s = hstring_to_rust(value);
    if !s.is_empty() && !is_well_formed_bcp47(&s) {
        return E_INVALIDARG;
    }
    *PRIMARY_LANG_OVERRIDE.lock().unwrap() = if s.is_empty() { s } else { canonicalize_bcp47(&s) };
    S_OK
}
unsafe extern "win64" fn al_get_languages(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ov = PRIMARY_LANG_OVERRIDE.lock().unwrap().clone();
    let sys = system_locale_tag();
    let mut langs = Vec::new();
    if !ov.is_empty() {
        langs.push(ov);
    }
    if !langs.iter().any(|l| l.eq_ignore_ascii_case(&sys)) {
        langs.push(sys);
    }
    std::ptr::write_unaligned(out, create_hstring_vector_view(langs));
    S_OK
}
unsafe extern "win64" fn al_get_manifest_languages(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_hstring_vector_view(vec![system_locale_tag()]));
    S_OK
}

fn app_lang_factory_instance() -> *mut c_void {
    *AL_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&AL_FAC_VTBL, || {
            [
                al_fac_qi as *const () as usize,
                al_fac_add_ref as *const () as usize,
                al_fac_release as *const () as usize,
                al_get_iids as *const () as usize,
                al_get_class_name as *const () as usize,
                al_get_trust_level as *const () as usize,
                al_activate as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&AL_STAT_VTBL, || {
            [
                al_stat_qi as *const () as usize,
                al_stat_add_ref as *const () as usize,
                al_stat_release as *const () as usize,
                al_get_iids as *const () as usize,
                al_get_class_name as *const () as usize,
                al_get_trust_level as *const () as usize,
                al_get_primary_override as *const () as usize,
                al_put_primary_override as *const () as usize,
                al_get_languages as *const () as usize,
                al_get_manifest_languages as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AppLangFactoryObj {
            vtbl_fac: vtbl_f,
            vtbl_stat: vtbl_s,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_GLOBALIZATION_PREFERENCES => Some(com_call_qi(glob_pref_factory_instance(), riid, ppv)),
        RC_LANGUAGE => Some(com_call_qi(language_factory_instance(), riid, ppv)),
        RC_GEOGRAPHIC_REGION => Some(com_call_qi(geo_factory_instance(), riid, ppv)),
        RC_APPLICATION_LANGUAGES => Some(com_call_qi(app_lang_factory_instance(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.globalization.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn language_factory_is_well_formed_and_properties() {
        unsafe {
            let cls = rust_to_hstring(RC_LANGUAGE).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            // ILanguageStatics::IsWellFormed (slot 6)
            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ILanguageStatics, &mut statics), S_OK);
            for (tag, expected) in [
                ("en-US", 1u8),
                ("zh-Hans-CN", 1),
                ("ar-SA", 1),
                ("ja-JP", 1),
                ("", 0),
                ("bad tag", 0),
                ("en--US", 0),
                ("a", 0),
            ] {
                let hs = rust_to_hstring(tag).unwrap();
                let mut ok = 99u8;
                assert_eq!(
                    com_call_slot(statics, 6, hs as u64, &mut ok as *mut _ as u64, 0),
                    S_OK
                );
                assert_eq!(ok, expected, "tag={tag}");
                WindowsDeleteString(hs);
            }

            // ILanguageFactory::CreateLanguage (slot 6)
            let mut lang_fac = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ILanguageFactory, &mut lang_fac), S_OK);

            let bad_hs = rust_to_hstring("not valid!").unwrap();
            let mut bad_lang: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(lang_fac, 6, bad_hs as u64, &mut bad_lang as *mut _ as u64, 0),
                E_INVALIDARG
            );
            WindowsDeleteString(bad_hs);

            let ar_hs = rust_to_hstring("ar-sa").unwrap();
            let mut lang = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(lang_fac, 6, ar_hs as u64, &mut lang as *mut _ as u64, 0),
                S_OK
            );
            WindowsDeleteString(ar_hs);

            let mut tag_out = 0usize;
            assert_eq!(com_call_slot(lang, 6, &mut tag_out as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(tag_out), "ar-SA");
            WindowsDeleteString(tag_out);

            let mut script_out = 0usize;
            assert_eq!(com_call_slot(lang, 9, &mut script_out as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(script_out), "Arab");
            WindowsDeleteString(script_out);

            let mut lang2 = std::ptr::null_mut();
            assert_eq!(com_call_qi(lang, &IID_ILanguage2, &mut lang2), S_OK);
            let mut dir = -1i32;
            assert_eq!(com_call_slot(lang2, 6, &mut dir as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(dir, 1);

            com_call_release(lang2);
            com_call_release(lang);
            com_call_release(lang_fac);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn globalization_preferences_languages_and_region() {
        unsafe {
            let cls = rust_to_hstring(RC_GLOBALIZATION_PREFERENCES).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(fac, &IID_IGlobalizationPreferencesStatics, &mut statics),
                S_OK
            );

            // get_Languages (slot 9)
            let mut vec = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 9, &mut vec as *mut _ as u64, 0, 0), S_OK);

            let mut size = 0u32;
            assert_eq!(com_call_slot(vec, 7, &mut size as *mut _ as u64, 0, 0), S_OK);
            assert!(size >= 1);

            let mut first = 0usize;
            assert_eq!(com_call_slot(vec, 6, 0, &mut first as *mut _ as u64, 0), S_OK);
            assert!(is_well_formed_bcp47(&hstring_to_rust(first)));
            WindowsDeleteString(first);

            // IIterable<HSTRING>::First (slot 6)
            let mut iterable = std::ptr::null_mut();
            assert_eq!(com_call_qi(vec, &IID_IIterable_HSTRING, &mut iterable), S_OK);
            let mut iter = std::ptr::null_mut();
            assert_eq!(com_call_slot(iterable, 6, &mut iter as *mut _ as u64, 0, 0), S_OK);
            let mut has = 0u8;
            assert_eq!(com_call_slot(iter, 7, &mut has as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(has, 1);

            // get_HomeGeographicRegion (slot 10)
            let mut region = 0usize;
            assert_eq!(com_call_slot(statics, 10, &mut region as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(region).len(), 2);
            WindowsDeleteString(region);

            com_call_release(iter);
            com_call_release(iterable);
            com_call_release(vec);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn geographic_region_exports_and_ordinals() {
        unsafe {
            let cls = rust_to_hstring(RC_GEOGRAPHIC_REGION).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut geo_fac = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IGeographicRegionFactory, &mut geo_fac), S_OK);
            let code = rust_to_hstring("JP").unwrap();
            let mut region = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(geo_fac, 6, code as u64, &mut region as *mut _ as u64, 0),
                S_OK
            );
            WindowsDeleteString(code);

            let mut c3 = 0usize;
            assert_eq!(com_call_slot(region, 8, &mut c3 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(c3), "JPN");
            WindowsDeleteString(c3);

            com_call_release(region);
            com_call_release(geo_fac);
            com_call_release(fac);
        }
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_globalization.dll")
            .expect("windows_globalization.dll missing");
        assert_eq!(dll.ordinals.len(), 3);
        for (ord, sym) in [
            (1u16, "DllCanUnloadNow"),
            (2, "DllGetActivationFactory"),
            (3, "DllGetClassObject"),
        ] {
            assert!(dll.ordinals.contains(&(ord, sym)), "missing ordinal {ord}={sym}");
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
