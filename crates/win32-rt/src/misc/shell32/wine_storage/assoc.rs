//! Ordered Windows SDK ASSOCIATIONELEMENT queries and property lists.
//! Each entry owns an ordinary SHLWAPI IQueryAssociations, so registry
//! key lifetime and string sizing match single-class queries. The SDK
//! documents namespace GetUIObjectOf and filesystem/folder fallbacks for
//! AssocGetDetailsOfPropKey. Property IDs follow Wine 12 include/propkey.h.
use super::super::{read_pidl_bytes, wine_com};
use super::{hresult_from_win32, interface, read_text, readable, writable};
use crate::com::{
    com_add_ref, com_call_slot_raw, com_release, guid, qi_helper, register_vtable_once, ComObj,
    ComPtr, Guid, IID_IUnknown,
};
use crate::misc::{oleaut32::SysAllocStringLen, shlwapi};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock, RwLock};

const CLSID_QUERY: Guid = guid("a07034fd-6caa-4954-ac3f-97a27216f98a");
const IID_QUERY: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");
const PROP_LIST: Guid = guid("c9944a21-a406-48fe-8225-aec7e24c211b");
const NO_ASSOCIATION: HRESULT = 0x8007_0483u32 as HRESULT;
const MISSING: HRESULT = 0x8007_0002u32 as HRESULT;
const NOT_FOUND: HRESULT = 0x8007_0490u32 as HRESULT;
const LIMIT: usize = 32768;

#[derive(Copy, Clone)]
#[repr(C)]
pub struct Element {
    kind: u32,
    key: HANDLE,
    name: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<Element>() == 24);

unsafe fn call(query: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(query.as_ptr(), slot, args).map_or(E_NOINTERFACE, |v| v as HRESULT)
}

unsafe fn initialized(
    flags: u32,
    name: LPCWSTR,
    key: HANDLE,
    owner: HWND,
) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut();
    let hr = shlwapi::AssocCreate(&CLSID_QUERY, &IID_QUERY, &mut ptr);
    if hr < 0 {
        return Err(hr);
    }
    let query = ComPtr::from_raw(ptr).ok_or(E_NOINTERFACE)?;
    let hr = call(
        &query,
        3,
        &[flags as u64, name as u64, key as u64, owner as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok(query)
}

unsafe fn by_name(flags: u32, name: &str) -> Result<ComPtr, HRESULT> {
    initialized(flags, to_wide_z(name).as_ptr(), null_mut(), null_mut())
}

unsafe fn element(item: Element) -> Result<ComPtr, HRESULT> {
    match item.kind {
        0 | 1 | 3 | 5 if !item.key.is_null() => initialized(0, null(), item.key, null_mut()),
        8 => by_name(0, "Folder"),
        9 => by_name(0, "*"),
        2 | 4 | 6 | 7 | 10 | 11 if !item.name.is_null() => {
            let name = read_text(item.name.cast(), true, LIMIT).map_err(hresult_from_win32)?;
            if name.is_empty() || (item.kind != 6 && name.contains(['\\', '/'])) {
                return Err(E_INVALIDARG);
            }
            match item.kind {
                4 => by_name(1, &format!(r"CLSID\{name}")),
                6 => by_name(2, &name),
                7 => by_name(0, &format!(r"SystemFileAssociations\{name}")),
                10 => by_name(0x800, &name),
                11 => by_name(0x1000, &name),
                _ => by_name(0, &name),
            }
        }
        _ => Err(E_INVALIDARG),
    }
}

// Do not retain guest pointers into the input array. Keep immutable
// snapshots while querying lower providers, even on a reentrant Init.
struct Chain(RwLock<Arc<[ComPtr]>>);
type This = *mut ComObj<Chain>;

unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !readable(iid, 1) || !writable(out, 1) {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_QUERY])
}

unsafe extern "win64" fn init(
    this: This,
    flags: u32,
    name: LPCWSTR,
    key: HANDLE,
    owner: HWND,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let entry = initialized(flags, name, key, owner);
    let hr = entry.as_ref().err().copied().unwrap_or(S_OK);
    let replacement = entry.into_iter().collect::<Vec<_>>().into();
    let previous = {
        let mut lock = ComObj::inner(this).0.write().unwrap();
        std::mem::replace(&mut *lock, replacement)
    };
    drop(previous);
    hr
}

fn missing(hr: HRESULT) -> bool {
    matches!(hr, NO_ASSOCIATION | MISSING | NOT_FOUND)
}

unsafe fn invoke(this: This, slot: usize, args: &[u64]) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let entries = ComObj::inner(this).0.read().unwrap().clone();
    let mut hr = NO_ASSOCIATION;
    for entry in entries.iter() {
        hr = call(entry, slot, args);
        if !missing(hr) {
            break;
        }
    }
    hr
}

unsafe extern "win64" fn string(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: LPWSTR,
    count: *mut u32,
) -> HRESULT {
    invoke(
        this,
        4,
        &[
            flags as u64,
            kind as u64,
            extra as u64,
            out as u64,
            count as u64,
        ],
    )
}
unsafe extern "win64" fn key(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: *mut HANDLE,
) -> HRESULT {
    invoke(
        this,
        5,
        &[flags as u64, kind as u64, extra as u64, out as u64],
    )
}
unsafe extern "win64" fn data(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    out: LPVOID,
    count: *mut u32,
) -> HRESULT {
    invoke(
        this,
        6,
        &[
            flags as u64,
            kind as u64,
            extra as u64,
            out as u64,
            count as u64,
        ],
    )
}
unsafe extern "win64" fn enumeration(
    this: This,
    flags: u32,
    kind: u32,
    extra: LPCWSTR,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    invoke(
        this,
        7,
        &[
            flags as u64,
            kind as u64,
            extra as u64,
            iid as u64,
            out as u64,
        ],
    )
}

fn combine(mut entries: Vec<ComPtr>) -> *mut c_void {
    if entries.len() == 1 {
        return entries.remove(0).into_raw();
    }
    static VT: OnceLock<[usize; 8]> = OnceLock::new();
    let methods = register_vtable_once(&VT, || {
        [
            query as *const () as usize,
            com_add_ref::<Chain> as *const () as usize,
            com_release::<Chain> as *const () as usize,
            init as *const () as usize,
            string as *const () as usize,
            key as *const () as usize,
            data as *const () as usize,
            enumeration as *const () as usize,
        ]
    });
    ComObj::new(methods, Chain(RwLock::new(entries.into()))).cast()
}

pub unsafe extern "win64" fn AssocCreateForClasses(
    classes: *const Element,
    count: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable(out, 1) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if count == 0 || classes.is_null() {
        return E_INVALIDARG;
    }
    if count as usize > super::super::MAX_SELECTION_ITEMS {
        return E_OUTOFMEMORY;
    }
    if !readable(classes, count as usize) || !readable(iid, 1) {
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    if requested != IID_QUERY && requested != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let mut entries = Vec::new();
    if entries.try_reserve_exact(count as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count as usize {
        match element(classes.add(i).read_unaligned()) {
            Ok(entry) => entries.push(entry),
            Err(hr) => return hr,
        }
    }
    out.write_unaligned(combine(entries));
    S_OK
}

unsafe fn item_query(folder: *mut c_void, child: *const u8) -> Result<ComPtr, HRESULT> {
    if let Ok(query) = wine_com::child_ui_object(folder, child, &IID_QUERY) {
        return if interface(query.as_ptr(), 7) {
            Ok(query)
        } else {
            Err(E_NOINTERFACE)
        };
    }

    // IShellFolder::GetAttributesOf and GetDisplayNameOf(SHGDN_FORPARSING).
    const FILESYSTEM: u32 = 0x4000_0000;
    const FOLDER: u32 = 0x2000_0000;
    const BROWSABLE: u32 = 0x0800_0000;
    let mut attrs = FILESYSTEM | FOLDER | BROWSABLE;
    let hr = com_call_slot_raw(
        folder,
        9,
        &[1, &child as *const _ as u64, &mut attrs as *mut _ as u64],
    )
    .map_or(E_NOINTERFACE, |v| v as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    if attrs & FOLDER != 0 && attrs & (FILESYSTEM | BROWSABLE) != 0 {
        return by_name(0, "Folder");
    }
    if attrs & FILESYSTEM == 0 {
        return Err(NO_ASSOCIATION);
    }
    let mut strret = [0u64; 34];
    let hr = com_call_slot_raw(
        folder,
        11,
        &[child as u64, 0x8000, strret.as_mut_ptr() as u64],
    )
    .map_or(E_NOINTERFACE, |v| v as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    let mut text = vec![0u16; LIMIT];
    let hr = shlwapi::StrRetToBufW(
        strret.as_mut_ptr().cast(),
        child,
        text.as_mut_ptr(),
        LIMIT as u32,
    );
    if hr < 0 {
        return Err(hr);
    }
    let path = read_text(text.as_ptr().cast(), true, LIMIT).map_err(hresult_from_win32)?;
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    let mut entries = Vec::new();
    if let Some(dot) = name.rfind('.').filter(|i| i + 1 < name.len()) {
        let suffix = &name[dot..];
        entries.push(by_name(0, suffix)?);
        entries.push(by_name(0, &format!(r"SystemFileAssociations\{suffix}"))?);
    }
    entries.push(by_name(0, "*")?);
    ComPtr::from_raw(combine(entries)).ok_or(E_NOINTERFACE)
}

fn property_name(format: Guid, id: u32) -> Option<&'static str> {
    if format != PROP_LIST {
        return None;
    }
    Some(match id {
        2 => "FullDetails",
        3 => "TileInfo",
        4 => "InfoTip",
        5 => "QuickTip",
        6 => "PreviewTitle",
        8 => "PreviewDetails",
        9 => "ExtendedTileInfo",
        10 => "FileOperationPrompt",
        11 => "ConflictPrompt",
        13 => "ContentViewModeForBrowse",
        14 => "ContentViewModeForSearch",
        _ => return None,
    })
}

unsafe fn property(query: &ComPtr, name: &str) -> Result<Vec<u16>, HRESULT> {
    // IQueryAssociations::GetData(ASSOCDATA_VALUE) returns raw bytes.
    // Accept only bounded, well-formed UTF-16 string values.
    let name = to_wide_z(name);
    let read = |buf: LPWSTR, n: &mut u32| {
        call(
            query,
            6,
            &[0, 6, name.as_ptr() as u64, buf as u64, n as *mut _ as u64],
        )
    };
    let mut length = 0u32;
    let hr = read(null_mut(), &mut length);
    if hr < 0 {
        return Err(hr);
    }
    let bad_data = hresult_from_win32(err::ERROR_INVALID_DATA);
    if length < 2 || length % 2 != 0 || length as usize > 2 * LIMIT {
        return Err(bad_data);
    }
    let mut text = vec![0u16; length as usize / 2];
    let hr = read(text.as_mut_ptr(), &mut length);
    if hr < 0 {
        return Err(hr);
    }
    if hr != S_OK || length < 2 || length % 2 != 0 || length as usize > 2 * text.len() {
        return Err(bad_data);
    }
    text.truncate(length as usize / 2);
    if text.pop() != Some(0) || text.contains(&0) || String::from_utf16(&text).is_err() {
        return Err(bad_data);
    }
    Ok(text)
}

pub unsafe extern "win64" fn AssocGetDetailsOfPropKey(
    folder: *mut c_void,
    child: *const u8,
    key: *const u8,
    value: *mut u8,
    found: *mut BOOL,
) -> HRESULT {
    if !writable(found, 1)
        || !writable(value, 24)
        || ((value as usize) < (found as usize).saturating_add(4)
            && (found as usize) < (value as usize).saturating_add(24))
    {
        return E_POINTER;
    }
    if !interface(folder, 12) || !readable(key, 20) {
        return E_POINTER;
    }
    let Some(bytes) = read_pidl_bytes(child) else {
        return E_INVALIDARG;
    };
    if bytes.len() <= 2 || child.cast::<u16>().read_unaligned() as usize + 2 != bytes.len() {
        return E_INVALIDARG;
    }
    let format = key.cast::<Guid>().read_unaligned();
    let id = key.add(16).cast::<u32>().read_unaligned();
    found.write_unaligned(FALSE);
    value.cast::<[u8; 24]>().write_unaligned([0; 24]); // VT_EMPTY
    let Some(name) = property_name(format, id) else {
        return S_OK;
    };
    let text = match item_query(folder, bytes.as_ptr()).and_then(|query| property(&query, name)) {
        Ok(text) => text,
        Err(hr) if missing(hr) => return S_OK,
        Err(hr) => return hr,
    };
    let result = SysAllocStringLen(text.as_ptr(), text.len() as u32);
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    value.cast::<u16>().write_unaligned(8); // VT_BSTR
    value.add(8).cast::<LPWSTR>().write_unaligned(result);
    found.write_unaligned(TRUE);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SysFreeString;
    use crate::misc::shell32::{
        wine_dialog::testing::Mount, wine_inspect::FileInfo, wine_redirect::tests::Hive,
    };

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

    unsafe fn set(class: &str, name: &str, value: &str) {
        let text = to_wide_z(value);
        assert_eq!(
            crate::advapi32::RegSetKeyValueW(
                HKCU,
                to_wide_z(&format!(r"Software\Classes\{class}")).as_ptr(),
                to_wide_z(name).as_ptr(),
                1,
                text.as_ptr().cast(),
                2 * text.len() as u32,
            ),
            0
        );
    }

    #[test]
    fn class_chain_preserves_priority_and_owns_nested_query_state() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap();
        let _user = Hive::isolated(HKCU);
        unsafe {
            set("ShellFirstClass", "InfoTip", "Preferred");
            set("ShellSecondClass", "InfoTip", "Other");
            set("ShellSecondClass", "PreviewTitle", "Fallback");
            let mut first = to_wide_z("ShellFirstClass");
            let mut second = to_wide_z("ShellSecondClass");
            let mut packed = [0u8; 49];
            let classes = packed.as_mut_ptr().add(1).cast::<Element>();
            classes.write_unaligned(Element {
                kind: 2,
                key: null_mut(),
                name: first.as_ptr(),
            });
            classes.add(1).write_unaligned(Element {
                kind: 2,
                key: null_mut(),
                name: second.as_ptr(),
            });
            let mut result = 1usize as *mut c_void;
            assert_eq!(
                AssocCreateForClasses(classes, 0, &IID_QUERY, &mut result),
                E_INVALIDARG
            );
            assert!(result.is_null());
            assert_eq!(
                AssocCreateForClasses(classes, 2, &Guid::ZERO, &mut result),
                E_NOINTERFACE
            );
            assert_eq!(
                AssocCreateForClasses(classes, 2, &IID_QUERY, &mut result),
                S_OK
            );
            first.fill(0);
            second.fill(0);
            let query = ComPtr::from_raw(result).unwrap();
            assert_eq!(
                property(&query, "InfoTip").unwrap(),
                "Preferred".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                property(&query, "PreviewTitle").unwrap(),
                "Fallback".encode_utf16().collect::<Vec<_>>()
            );
            let other = to_wide_z("ShellFirstClass");
            assert_eq!(call(&query, 3, &[0, other.as_ptr() as u64, 0, 0]), S_OK);
            assert_eq!(property(&query, "PreviewTitle"), Err(MISSING));
            assert!(query.query_interface(&IID_IUnknown).is_ok());
            classes.cast::<u32>().write_unaligned(0xffff);
            assert_eq!(
                AssocCreateForClasses(classes, 1, &IID_QUERY, &mut result),
                E_INVALIDARG
            );
            assert!(result.is_null());
        }
    }

    #[test]
    fn property_details_bind_the_real_parent_and_return_a_bstr() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap();
        let _user = Hive::isolated(HKCU);
        let dir = Mount::new();
        std::fs::write(dir.root.join("document.pftitles"), b"").unwrap();
        unsafe {
            set(".pftitles", "", "ShellPropertyTest");
            set(
                "ShellPropertyTest",
                "PreviewTitle",
                "prop:System.ItemNameDisplay",
            );
            let pidl = FileInfo::read(r"Q:\TestShell\document.pftitles")
                .unwrap()
                .idlist()
                .unwrap();
            let folder_id = guid("000214e6-0000-0000-c000-000000000046");
            let mut raw = null_mut();
            let mut child = null();
            assert_eq!(
                wine_com::SHBindToParent(
                    pidl.as_ptr(),
                    (&folder_id as *const Guid).cast(),
                    &mut raw,
                    &mut child
                ),
                S_OK
            );
            let folder = ComPtr::from_raw(raw).unwrap();
            let mut key = [0u8; 21];
            let key = key.as_mut_ptr().add(1);
            key.cast::<Guid>().write_unaligned(PROP_LIST);
            key.add(16).cast::<u32>().write_unaligned(6);
            let mut bytes = [0xabu8; 26];
            let out = bytes.as_mut_ptr().add(1);
            let mut found: BOOL = 7;
            assert_eq!(
                AssocGetDetailsOfPropKey(folder.as_ptr(), null(), key, out, &mut found),
                E_INVALIDARG
            );
            assert_eq!(found, 7);
            assert_eq!(
                AssocGetDetailsOfPropKey(folder.as_ptr(), child, key, out, &mut found),
                S_OK
            );
            assert_eq!(found, TRUE);
            assert_eq!(out.cast::<u16>().read_unaligned(), 8);
            assert_eq!((bytes[0], bytes[25]), (0xab, 0xab));
            let text = out.add(8).cast::<LPWSTR>().read_unaligned();
            assert_eq!(
                read_text(text.cast(), true, LIMIT).unwrap(),
                "prop:System.ItemNameDisplay"
            );
            SysFreeString(text);
            key.add(16).cast::<u32>().write_unaligned(4);
            assert_eq!(
                AssocGetDetailsOfPropKey(folder.as_ptr(), child, key, out, &mut found),
                S_OK
            );
            assert_eq!(found, FALSE);
            assert_eq!(out.cast::<u16>().read_unaligned(), 0);
        }
    }
}
