//! Typed shell property-bag helpers, adapted from ReactOS
//! dll/win32/shlwapi/ordinal.c (1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001–2003 Jon Griffiths) and propbag.cpp (2023 Katayama Hirofumi MZ).
//! Win64 layout and method order from Wine 12 include/oaidl.idl.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{valid_table, SHPropertyBag_ReadLONG};
use crate::com::{self, guid, ComPtr, Guid, IID_IStream};
use crate::misc::oleaut32 as ole;
use crate::misc::shell32::{accessible, checked_units};
use crate::types::*;
use std::ptr::null_mut;

mod memory;
mod profile;
pub(super) use memory::SHCreatePropertyBagOnMemory;
pub(super) use profile::{
    SHCreatePropertyBagOnProfileSection, SHGetIniStringUTF7W, SHSetIniStringUTF7W,
};

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_BYTES: u16 = 0x2011;
const MAX_NAME: usize = 32768;

// A VARIANT returned by IPropertyBag::Read owns its BSTR, array or
// interface. Transfer to the caller only after all conversions succeed.
#[derive(Default)]
struct Variant([u64; 3]);

impl Drop for Variant {
    fn drop(&mut self) {
        unsafe {
            ole::VariantClear(self.0.as_mut_ptr().cast());
        }
    }
}

impl Variant {
    fn vt(&self) -> u16 {
        self.0[0] as u16
    }

    unsafe fn assign(&self, dst: &mut Variant, vt: u16) -> HRESULT {
        if vt == VT_EMPTY || self.vt() == vt {
            return ole::VariantCopy(dst.0.as_mut_ptr().cast(), self.0.as_ptr().cast());
        }
        // A shell property bag accepts hex strings for integer properties.
        // Convert through a 32-bit temporary to preserve the high bit.
        if self.vt() == VT_BSTR && matches!(vt, 2 | 3 | 16..=19 | 22 | 23) {
            let mut n = 0;
            if super::StrToIntExW(self.0[1] as LPCWSTR, 1, &mut n) != FALSE {
                let ty = if matches!(vt, 2 | 3 | 16 | 22) {
                    VT_I4
                } else {
                    VT_UI4
                };
                let value = [u64::from(ty), u64::from(n as u32), 0];
                return ole::VariantChangeType(
                    dst.0.as_mut_ptr().cast(),
                    value.as_ptr().cast(),
                    0,
                    vt,
                );
            }
        }
        ole::VariantChangeType(dst.0.as_mut_ptr().cast(), self.0.as_ptr().cast(), 0, vt)
    }

    unsafe fn into_raw(mut self, dst: *mut u8) {
        dst.cast::<[u64; 3]>()
            .write_unaligned(std::mem::take(&mut self.0));
    }
}

unsafe fn units(s: LPCWSTR) -> Result<Vec<u16>, HRESULT> {
    match checked_units(s, MAX_NAME) {
        Ok(v) if v.len() < MAX_NAME => Ok(v),
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn read(bag: LPVOID, name: LPCWSTR, vt: u16) -> Result<Variant, HRESULT> {
    if !valid_table(bag, 3) {
        return Err(E_INVALIDARG);
    }
    units(name)?;
    let mut value = Variant([u64::from(vt), 0, 0]);
    let hr = com::com_call_slot(bag, 3, name as u64, value.0.as_mut_ptr() as u64, 0);
    if hr < 0 {
        return Err(hr);
    }
    if value.vt() == vt || vt == VT_EMPTY {
        return Ok(value);
    }
    let mut converted = Variant::default();
    let hr = value.assign(&mut converted, vt);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(converted)
    }
}

unsafe fn write(bag: LPVOID, name: LPCWSTR, vt: u16, bits: u64) -> HRESULT {
    if !valid_table(bag, 4) || units(name).is_err() {
        return E_INVALIDARG;
    }
    // Write borrows the VARIANT. Keeping an interface after returning
    // from Write is the responsibility of the receiving property bag.
    let mut value = [u64::from(vt), bits, 0];
    com::com_call_slot(bag, 4, name as u64, value.as_mut_ptr() as u64, 0)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadType(
    bag: LPVOID,
    name: LPCWSTR,
    dst: *mut u8,
    vt: u16,
) -> HRESULT {
    if !accessible(dst, 24, true) {
        return E_INVALIDARG;
    }
    match read(bag, name, vt) {
        Ok(value) => {
            value.into_raw(dst);
            S_OK
        }
        Err(hr) => {
            dst.cast::<u16>().write_unaligned(VT_EMPTY);
            hr
        }
    }
}

pub(super) unsafe extern "win64" fn SHPropertyBag_Delete(bag: LPVOID, name: LPCWSTR) -> HRESULT {
    write(bag, name, VT_EMPTY, 0)
}

unsafe fn scalar<T>(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut T,
    vt: u16,
    convert: impl FnOnce(u64) -> T,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    match read(bag, name, vt) {
        Err(hr) => hr,
        Ok(value) => {
            out.write_unaligned(convert(value.0[1]));
            S_OK
        }
    }
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadBOOL(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut BOOL,
) -> HRESULT {
    scalar(bag, name, out, VT_BOOL, |x| (x as i16 == -1) as BOOL)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadBOOLOld(
    bag: LPVOID,
    name: LPCWSTR,
    fallback: BOOL,
) -> BOOL {
    let mut value = fallback;
    SHPropertyBag_ReadBOOL(bag, name, &mut value);
    value
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteBOOL(
    bag: LPVOID,
    name: LPCWSTR,
    value: BOOL,
) -> HRESULT {
    write(bag, name, VT_BOOL, if value != FALSE { 0xffff } else { 0 })
}

// Despite the SHORT signature, the property bag sees VT_UI2.
pub(super) unsafe extern "win64" fn SHPropertyBag_ReadSHORT(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut i16,
) -> HRESULT {
    scalar(bag, name, out, VT_UI2, |x| x as i16)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteSHORT(
    bag: LPVOID,
    name: LPCWSTR,
    value: i16,
) -> HRESULT {
    write(bag, name, VT_UI2, u64::from(value as u16))
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadDWORD(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut u32,
) -> HRESULT {
    scalar(bag, name, out, VT_UI4, |x| x as u32)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteDWORD(
    bag: LPVOID,
    name: LPCWSTR,
    value: u32,
) -> HRESULT {
    write(bag, name, VT_UI4, u64::from(value))
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteLONG(
    bag: LPVOID,
    name: LPCWSTR,
    value: i32,
) -> HRESULT {
    write(bag, name, VT_I4, u64::from(value as u32))
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadBSTR(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut LPWSTR,
) -> HRESULT {
    if !accessible(out, 1, true) || bag.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    match read(bag, name, VT_BSTR) {
        Err(hr) => hr,
        Ok(mut value) => {
            out.write_unaligned(value.0[1] as LPWSTR);
            value.0[0] = u64::from(VT_EMPTY);
            S_OK
        }
    }
}

unsafe fn copy_string(dst: LPWSTR, cap: i32, units: &[u16]) -> Result<usize, HRESULT> {
    if cap <= 0 {
        return Err(E_INVALIDARG);
    }
    let n = units
        .iter()
        .take(cap as usize - 1)
        .take_while(|&&u| u != 0)
        .count();
    if !accessible(dst, n + 1, true) {
        return Err(E_INVALIDARG);
    }
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast::<u8>(), n * 2);
    dst.add(n).write_unaligned(0);
    Ok(n)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadStr(
    bag: LPVOID,
    name: LPCWSTR,
    dst: LPWSTR,
    cap: i32,
) -> HRESULT {
    if bag.is_null() || name.is_null() || cap <= 0 || !accessible(dst, 1, true) {
        return E_INVALIDARG;
    }
    let Ok(value) = read(bag, name, VT_BSTR) else {
        return E_FAIL;
    };
    let string = value.0[1] as LPCWSTR;
    if string.is_null() {
        dst.write_unaligned(0);
        return S_OK;
    }
    let Ok(raw) = checked_units(
        string,
        (cap as usize).min(crate::strings::DEFAULT_MAX_STR_LEN),
    ) else {
        return E_FAIL;
    };
    copy_string(dst, cap, &raw).map_or_else(|err| err, |_| S_OK)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteStr(
    bag: LPVOID,
    name: LPCWSTR,
    value: LPCWSTR,
) -> HRESULT {
    if bag.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let cap = crate::strings::DEFAULT_MAX_STR_LEN;
    let raw = match checked_units(value, cap) {
        Ok(v) if v.len() < cap => v,
        _ => return E_INVALIDARG,
    };
    let text = ole::SysAllocStringLen(raw.as_ptr(), raw.len() as u32);
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = write(bag, name, VT_BSTR, text as u64);
    ole::SysFreeString(text);
    hr
}

unsafe fn array_guid(array: *mut u8) -> Option<Guid> {
    let mut lo = 0;
    let mut hi = 0;
    let mut data = null_mut();
    if !accessible(array, 32, false)
        || ole::SafeArrayGetDim(array.cast()) != 1
        || ole::SafeArrayGetElemsize(array) != 1
        || ole::SafeArrayGetLBound(array, 1, &mut lo) < 0
        || ole::SafeArrayGetUBound(array, 1, &mut hi) < 0
        || i64::from(hi) - i64::from(lo) < 15
        || ole::SafeArrayAccessData(array, &mut data) < 0
    {
        return None;
    }
    let result =
        accessible(data.cast::<Guid>(), 1, false).then(|| data.cast::<Guid>().read_unaligned());
    ole::SafeArrayUnaccessData(array);
    result
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadGUID(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut Guid,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    let v = match read(bag, name, VT_EMPTY) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let id = match v.vt() {
        VT_BYTES => array_guid(v.0[1] as *mut u8),
        VT_BSTR if v.0[1] != 0 => {
            let mut id = Guid::ZERO;
            (super::GUIDFromStringW(v.0[1] as LPCWSTR, (&raw mut id).cast()) != FALSE).then_some(id)
        }
        _ => return E_INVALIDARG,
    };
    match id {
        Some(id) => {
            out.write_unaligned(id);
            S_OK
        }
        None => E_FAIL,
    }
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteGUID(
    bag: LPVOID,
    name: LPCWSTR,
    id: *const Guid,
) -> HRESULT {
    let mut text = [0; 39];
    if !accessible(id, 1, false) || super::SHStringFromGUIDW(id.cast(), text.as_mut_ptr(), 39) != 39
    {
        return E_INVALIDARG;
    }
    SHPropertyBag_WriteStr(bag, name, text.as_ptr())
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadStream(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    match read(bag, name, VT_UNKNOWN) {
        Err(hr) => hr,
        Ok(v) if valid_table(v.0[1] as LPVOID, 2) => {
            com::com_call_qi(v.0[1] as LPVOID, &IID_IStream, out)
        }
        Ok(_) => E_NOINTERFACE,
    }
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteStream(
    bag: LPVOID,
    name: LPCWSTR,
    stream: LPVOID,
) -> HRESULT {
    if !valid_table(stream, 2) {
        return E_INVALIDARG;
    }
    write(bag, name, VT_UNKNOWN, stream as u64)
}

const POINT_NAMES: [&str; 2] = [".x", ".y"];
const RECT_NAMES: [&str; 4] = [".left", ".top", ".right", ".bottom"];

unsafe fn field_names<const N: usize>(
    name: LPCWSTR,
    suffixes: [&str; N],
) -> Result<[Vec<u16>; N], HRESULT> {
    let prefix = units(name)?;
    if suffixes
        .iter()
        .any(|suffix| prefix.len() + suffix.len() >= 260)
    {
        return Err(E_FAIL);
    }
    Ok(suffixes.map(|suffix| {
        prefix
            .iter()
            .copied()
            .chain(suffix.encode_utf16())
            .chain([0])
            .collect()
    }))
}

unsafe fn read_fields<const N: usize>(
    bag: LPVOID,
    name: LPCWSTR,
    suffixes: [&str; N],
    out: *mut i32,
) -> HRESULT {
    if bag.is_null() || !accessible(out, N, true) {
        return E_INVALIDARG;
    }
    let names = match field_names(name, suffixes) {
        Ok(names) => names,
        Err(hr) => return hr,
    };
    let mut hr = S_OK;
    for (i, field) in names.iter().enumerate() {
        hr = SHPropertyBag_ReadLONG(bag, field.as_ptr(), out.add(i));
        if hr < 0 {
            break;
        }
    }
    hr
}

unsafe fn write_fields<const N: usize>(
    bag: LPVOID,
    name: LPCWSTR,
    suffixes: [&str; N],
    input: *const i32,
) -> HRESULT {
    if bag.is_null() || !accessible(input, N, false) {
        return E_INVALIDARG;
    }
    let names = match field_names(name, suffixes) {
        Ok(names) => names,
        Err(hr) => return hr,
    };
    let mut hr = S_OK;
    for (i, field) in names.iter().enumerate() {
        hr = SHPropertyBag_WriteLONG(bag, field.as_ptr(), input.add(i).read_unaligned());
        if hr < 0 {
            // The shell returns the first successful cleanup status. A
            // rejected .bottom produces one extra VT_EMPTY write to .right
            // if deletion succeeds (ReactOS SHPropertyBag_WriteTest).
            for previous in names[..i].iter().rev() {
                hr = SHPropertyBag_Delete(bag, previous.as_ptr());
                if hr >= 0 {
                    break;
                }
            }
            break;
        }
    }
    hr
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadPOINTL(
    bag: LPVOID,
    name: LPCWSTR,
    point: *mut i32,
) -> HRESULT {
    read_fields(bag, name, POINT_NAMES, point)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WritePOINTL(
    bag: LPVOID,
    name: LPCWSTR,
    point: *const i32,
) -> HRESULT {
    write_fields(bag, name, POINT_NAMES, point)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadRECTL(
    bag: LPVOID,
    name: LPCWSTR,
    rect: *mut i32,
) -> HRESULT {
    read_fields(bag, name, RECT_NAMES, rect)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WriteRECTL(
    bag: LPVOID,
    name: LPCWSTR,
    rect: *const i32,
) -> HRESULT {
    write_fields(bag, name, RECT_NAMES, rect)
}

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadPOINTS(
    bag: LPVOID,
    name: LPCWSTR,
    out: *mut i16,
) -> HRESULT {
    if !accessible(out, 2, true) {
        return E_INVALIDARG;
    }
    let mut point = [0i32; 2];
    let hr = SHPropertyBag_ReadPOINTL(bag, name, point.as_mut_ptr());
    if hr >= 0 {
        out.cast::<[i16; 2]>()
            .write_unaligned(point.map(|v| v as i16));
    }
    hr
}

pub(super) unsafe extern "win64" fn SHPropertyBag_WritePOINTS(
    bag: LPVOID,
    name: LPCWSTR,
    input: *const i16,
) -> HRESULT {
    if !accessible(input, 2, false) {
        return E_INVALIDARG;
    }
    let point = input.cast::<[i16; 2]>().read_unaligned().map(i32::from);
    SHPropertyBag_WritePOINTL(bag, name, point.as_ptr())
}

pub(super) unsafe extern "win64" fn SHGetPerScreenResName(
    dst: LPWSTR,
    capacity: i32,
    reserved: u32,
) -> i32 {
    use crate::misc::gdi32::GetDeviceCaps;
    use crate::user32::{misc::GetSystemMetrics, window};
    if reserved != 0 || capacity <= 0 || dst.is_null() {
        return 0;
    }
    let dc = window::GetDC(null_mut());
    if dc == 0 {
        return 0;
    }
    let width = GetDeviceCaps(dc, 8);
    let height = GetDeviceCaps(dc, 10);
    window::ReleaseDC(null_mut(), dc);
    let count = GetSystemMetrics(80); // SM_CMONITORS
    let name = format!("{width}x{height}({count})");
    let units: Vec<_> = name.encode_utf16().collect();
    copy_string(dst, capacity, &units).unwrap_or(0) as i32
}

// IShellBrowserService changed IID and method order across the XP, Vista
// and Windows 7 shell versions. Always request the interface matching the
// slot before calling GetPropertyBag. See Geoff Chappell's documentation
// of IUnknown_QueryServicePropertyBag and Wine include/shlguid.h.
fn browser_service(major: u32, minor: u32) -> (Guid, usize) {
    match (major, minor) {
        (0..=5, _) => (guid("1307ee17-ea83-49eb-96b2-3a28e2d7048a"), 3),
        (6, 0) => (guid("f5a24314-5b8b-44fa-bc2e-31285544b520"), 33),
        _ => (guid("dfbc7e30-f9e5-455f-88f8-fa98c1e494ca"), 19),
    }
}

pub(super) unsafe extern "win64" fn IUnknown_QueryServicePropertyBag(
    obj: LPVOID,
    flags: u32,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    const TOP_LEVEL_BROWSER: Guid = guid("4c96be40-915c-11cf-99d3-00aa004ae837");
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !valid_table(obj, 2) || !accessible(iid, 1, false) {
        return E_INVALIDARG;
    }
    let version = crate::kernel32::sysinfo::GetVersion();
    let (service_iid, slot) = browser_service(version & 255, version >> 8 & 255);
    let mut raw = null_mut();
    let hr =
        crate::misc::shcore::IUnknown_QueryService(obj, &TOP_LEVEL_BROWSER, &service_iid, &mut raw);
    if hr < 0 {
        return hr;
    }
    if !valid_table(raw, 2) {
        return E_NOINTERFACE;
    }
    let Some(service) = ComPtr::from_raw(raw) else {
        return E_NOINTERFACE;
    };
    if !valid_table(service.as_ptr(), slot) {
        return E_NOINTERFACE;
    }
    com::com_call_slot(
        service.as_ptr(),
        slot,
        u64::from(flags),
        iid as u64,
        out as u64,
    )
}

// ReactOS dll/win32/shlwapi/utils.cpp (2023–24 Katayama Hirofumi MZ).
// IWebBrowser2::ShowBrowserBar, exdisp.h. All three arguments are pointers
// to VARIANTs, including the unspecified size.
pub(super) unsafe extern "win64" fn IUnknown_ShowBrowserBar(
    obj: LPVOID,
    class: *const Guid,
    visible: BOOL,
) -> HRESULT {
    const WEB_BROWSER2: Guid = guid("d30c1661-cdaf-11d0-8a3e-00c04fc9e26e");
    if obj.is_null() {
        return E_FAIL;
    }
    if !valid_table(obj, 2) || !accessible(class, 1, false) {
        return E_POINTER;
    }
    let mut raw = null_mut();
    let hr = super::wine_com::IUnknown_QueryServiceForWebBrowserApp(obj, &WEB_BROWSER2, &mut raw);
    if hr < 0 {
        return hr;
    }
    if !valid_table(raw, 2) {
        return E_NOINTERFACE;
    }
    let Some(service) = ComPtr::from_raw(raw) else {
        return E_NOINTERFACE;
    };
    if !valid_table(service.as_ptr(), 55) {
        return E_NOINTERFACE;
    }
    let mut text = [0u16; 40];
    if crate::misc::ole32::StringFromGUID2(class.cast(), text.as_mut_ptr(), 40) == 0 {
        return E_INVALIDARG;
    }
    let bstr = ole::SysAllocString(text.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut name = Variant([u64::from(VT_BSTR), bstr as u64, 0]);
    let mut show = Variant([u64::from(VT_BOOL), if visible == 0 { 0 } else { 0xffff }, 0]);
    let mut size = Variant::default();
    com::com_call_slot(
        service.as_ptr(),
        55,
        name.0.as_mut_ptr() as u64,
        show.0.as_mut_ptr() as u64,
        size.0.as_mut_ptr() as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");

    unsafe fn memory(mode: u32) -> ComPtr {
        let mut raw = null_mut();
        assert_eq!(SHCreatePropertyBagOnMemory(mode, &BAG, &mut raw), S_OK);
        ComPtr::from_raw(raw).unwrap()
    }

    #[test]
    fn typed_reads_use_the_requested_variant_and_leave_scalar_failures_untouched() {
        unsafe {
            let name = to_wide_z("Width");
            let lower = to_wide_z("width");
            let mut raw = 7usize as LPVOID;
            assert_eq!(
                SHCreatePropertyBagOnMemory(2, &Guid::ZERO, &mut raw),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
            assert_eq!(SHCreatePropertyBagOnMemory(2, null(), &mut raw), E_POINTER);
            for mode in 0..=2 {
                let obj = memory(mode);
                let bag = obj.as_ptr();
                let mut bytes = [0xcdu8; 26];
                let dst = bytes.as_mut_ptr().add(1);
                assert_eq!(
                    SHPropertyBag_ReadDWORD(bag, name.as_ptr(), dst.cast()),
                    E_FAIL
                );
                assert_eq!(bytes, [0xcd; 26]);
                assert_eq!(SHPropertyBag_WriteSHORT(bag, name.as_ptr(), -2), S_OK);
                assert_eq!(
                    SHPropertyBag_ReadType(bag, lower.as_ptr(), dst, VT_EMPTY),
                    S_OK
                );
                assert_eq!(dst.cast::<u16>().read_unaligned(), VT_UI2);
                assert_eq!(dst.add(8).cast::<i16>().read_unaligned(), -2);
                assert_eq!([bytes[0], bytes[25]], [0xcd; 2]);
                let mut short = 0;
                assert_eq!(
                    SHPropertyBag_ReadSHORT(bag, name.as_ptr(), &mut short),
                    S_OK
                );
                assert_eq!(short, -2);
                assert_eq!(SHPropertyBag_WriteDWORD(bag, name.as_ptr(), u32::MAX), S_OK);
                assert_eq!(
                    SHPropertyBag_ReadDWORD(bag, name.as_ptr(), dst.cast()),
                    S_OK
                );
                assert_eq!(dst.cast::<u32>().read_unaligned(), u32::MAX);
                assert_eq!(SHPropertyBag_WriteBOOL(bag, name.as_ptr(), 77), S_OK);
                assert_eq!(SHPropertyBag_ReadBOOLOld(bag, name.as_ptr(), 0), TRUE);
                assert_eq!(SHPropertyBag_Delete(bag, name.as_ptr()), S_OK);
                assert_eq!(SHPropertyBag_ReadBOOLOld(bag, name.as_ptr(), 21), 21);
                assert_eq!(
                    SHPropertyBag_ReadType(bag, name.as_ptr(), dst, VT_I4),
                    E_FAIL
                );
                assert_eq!(dst.cast::<u16>().read_unaligned(), VT_EMPTY);
            }
        }
    }

    #[test]
    fn strings_have_independent_ownership_and_bounded_unaligned_output() {
        unsafe {
            let obj = memory(2);
            let bag = obj.as_ptr();
            let key = to_wide_z("Label");
            let name = key.as_ptr();
            let mut text = to_wide_z("0x7fffffff");
            assert_eq!(SHPropertyBag_WriteStr(bag, name, text.as_ptr()), S_OK);
            text.fill(0);
            let mut n = 0;
            assert_eq!(SHPropertyBag_ReadLONG(bag, name, &mut n), S_OK);
            assert_eq!(n, i32::MAX);
            let mut dst = [0x55u8; 10];
            let raw = dst.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SHPropertyBag_ReadStr(bag, name, raw, 0), E_INVALIDARG);
            assert_eq!(dst, [0x55; 10]);
            assert_eq!(SHPropertyBag_ReadStr(bag, name, raw, 4), S_OK);
            assert_eq!(
                raw.cast::<[u16; 4]>().read_unaligned().as_slice(),
                to_wide_z("0x7")
            );
            assert_eq!([dst[0], dst[9]], [0x55; 2]);
            let mut bstr = null_mut();
            assert_eq!(SHPropertyBag_ReadBSTR(bag, name, &mut bstr), S_OK);
            drop(obj);
            assert_eq!(crate::strings::from_wide(bstr), "0x7fffffff");
            ole::SysFreeString(bstr);
        }
    }

    #[test]
    fn shapes_use_named_fields_and_validate_long_prefixes() {
        unsafe {
            let obj = memory(2);
            let bag = obj.as_ptr();
            let key = to_wide_z("Bounds");
            let values = [i32::MIN, 47, -5, i32::MAX];
            assert_eq!(
                SHPropertyBag_WriteRECTL(bag, key.as_ptr(), values.as_ptr()),
                S_OK
            );
            let mut bottom = 0;
            assert_eq!(
                SHPropertyBag_ReadLONG(bag, to_wide_z("bounds.bottom").as_ptr(), &mut bottom),
                S_OK
            );
            assert_eq!(bottom, i32::MAX);
            let mut storage = [0xceu8; 18];
            let out = storage.as_mut_ptr().add(1);
            assert_eq!(SHPropertyBag_ReadRECTL(bag, key.as_ptr(), out.cast()), S_OK);
            assert_eq!(out.cast::<[i32; 4]>().read_unaligned(), values);
            let points = [-317i16, 770];
            assert_eq!(
                SHPropertyBag_WritePOINTS(bag, key.as_ptr(), points.as_ptr()),
                S_OK
            );
            assert_eq!(
                SHPropertyBag_ReadPOINTL(bag, key.as_ptr(), out.cast()),
                S_OK
            );
            assert_eq!(
                out.cast::<[i32; 2]>().read_unaligned(),
                points.map(i32::from)
            );
            assert_eq!(
                SHPropertyBag_ReadPOINTS(bag, key.as_ptr(), out.cast()),
                S_OK
            );
            assert_eq!(out.cast::<[i16; 2]>().read_unaligned(), points);
            assert_eq!([storage[0], storage[17]], [0xce; 2]);
            let long = to_wide_z(&"k".repeat(253));
            assert_eq!(
                SHPropertyBag_WriteRECTL(bag, long.as_ptr(), values.as_ptr()),
                E_FAIL
            );
            assert_eq!(
                SHPropertyBag_WritePOINTL(bag, long.as_ptr(), values.as_ptr()),
                S_OK
            );
        }
    }

    #[test]
    fn guid_accepts_text_or_safearray_and_stream_holds_an_independent_reference() {
        unsafe {
            let obj = memory(2);
            let bag = obj.as_ptr();
            let key = to_wide_z("Object");
            let name = key.as_ptr();
            let mut got = Guid::ZERO;
            assert_eq!(SHPropertyBag_WriteGUID(bag, name, &BAG), S_OK);
            assert_eq!(SHPropertyBag_ReadGUID(bag, name, &mut got), S_OK);
            assert_eq!(got, BAG);
            let bytes = ole::SafeArrayCreateVector(17, -2, 16);
            assert!(!bytes.is_null());
            let mut p = null_mut();
            assert_eq!(ole::SafeArrayAccessData(bytes, &mut p), S_OK);
            p.cast::<Guid>().write_unaligned(IID_IStream);
            assert_eq!(ole::SafeArrayUnaccessData(bytes), S_OK);
            assert_eq!(write(bag, name, VT_BYTES, bytes as u64), S_OK);
            assert_eq!(ole::SafeArrayDestroy(bytes), S_OK);
            assert_eq!(SHPropertyBag_ReadGUID(bag, name, &mut got), S_OK);
            assert_eq!(got, IID_IStream);
            let stream = super::super::SHCreateMemStream(b"stream".as_ptr(), 6);
            assert!(!stream.is_null());
            assert_eq!(SHPropertyBag_WriteStream(bag, name, stream), S_OK);
            com::com_call_release(stream);
            let mut result = null_mut();
            assert_eq!(SHPropertyBag_ReadStream(bag, name, &mut result), S_OK);
            drop(obj);
            let mut value = [0u8; 6];
            assert_eq!(
                crate::misc::shcore::IStream_Read(result, value.as_mut_ptr().cast(), 6),
                S_OK
            );
            assert_eq!(&value, b"stream");
            assert_eq!(com::com_call_release(result), 0);
        }
    }

    #[test]
    fn service_family_and_per_screen_geometry_respect_output_boundaries() {
        unsafe {
            assert_eq!(browser_service(5, 1).1, 3);
            assert_eq!(browser_service(6, 0).1, 33);
            assert_eq!(browser_service(6, 1).1, 19);
            let mut result = 1usize as LPVOID;
            assert_eq!(
                IUnknown_QueryServicePropertyBag(null_mut(), 0, &BAG, &mut result),
                E_INVALIDARG
            );
            assert!(result.is_null());
            let mut name = [0xccu16; 64];
            assert_eq!(SHGetPerScreenResName(name.as_mut_ptr(), 64, 1), 0);
            assert_eq!(name, [0xcc; 64]);
            let n = SHGetPerScreenResName(name.as_mut_ptr(), 64, 0);
            assert!(n > 0 && n < 64);
            let s = String::from_utf16_lossy(&name[..n as usize]);
            assert!(s.contains('x') && s.ends_with(')'));
            assert_eq!(name[n as usize], 0);
        }
    }
}
