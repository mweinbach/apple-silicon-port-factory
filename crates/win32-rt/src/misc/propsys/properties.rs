// Native property lists, store access and display helpers. COM layouts from
// Wine 12.0-rc2 include/propsys.idl (Copyright 2009 Maarten Lankhorst).
// See also dlls/propsys/propsys_main.c (Copyright 1997, 2002 Alexandre
// Julliard, 2008 James Hawkins) and the Windows IPropertySystem contract.
// SPDX-License-Identifier: LGPL-2.1-or-later

pub(super) mod metadata;
pub(super) mod ranges;
pub(super) mod related;

use super::*;
use crate::com::com_call_slot;

const IID_IPropertyDescriptionList: Guid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");

struct DescriptionList(Vec<PropertyDescInner>);
type ListPtr = *mut ComObj<DescriptionList>;

unsafe extern "win64" fn list_qi(
    this: ListPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_IPropertyDescriptionList])
}

unsafe extern "win64" fn list_count(this: ListPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).0.len() as u32);
    S_OK
}

unsafe extern "win64" fn list_at(
    this: ListPtr,
    index: u32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(item) = ComObj::inner(this).0.get(index as usize) else {
        return E_INVALIDARG;
    };
    // A caller can retain this description after releasing the list.
    create_propdesc_with_flags(item.desc.clone(), item.view_flags, riid, out)
}

unsafe fn create_list(
    entries: Vec<PropertyDescInner>,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            list_qi as *const () as usize,
            com_add_ref::<DescriptionList> as *const () as usize,
            com_release::<DescriptionList> as *const () as usize,
            list_count as *const () as usize,
            list_at as *const () as usize,
        ]
    });
    let obj = ComObj::new(vtable, DescriptionList(entries));
    let hr = list_qi(obj, riid.cast(), out);
    com_release(obj);
    hr
}

// The flags on a prop: entry are per-list display metadata. They must not
// change the flags returned by an unrelated canonical-name lookup.
pub(super) fn entry_flags(mut entry: &str) -> Result<(&str, u32), HRESULT> {
    let mut view_flags = 0;
    while let Some(first) = entry.as_bytes().first() {
        view_flags |= match first {
            b'|' => 0x0001, // PDVF_CENTERALIGN
            b'/' => 0x0002, // PDVF_RIGHTALIGN
            b'^' => 0x0004, // PDVF_BEGINNEWGROUP
            b'#' => 0x0008, // PDVF_FILLAREA
            b'-' => 0x0010, // PDVF_SORTDESCENDING
            b'*' => 0x0020, // PDVF_SHOWONLYIFPRESENT
            b'0' => 0x01c0, // default, primary and secondary
            b'1' => 0x0180, // primary and secondary
            b'2' => 0x0100, // secondary
            b'~' => 0x0200, // PDVF_HIDELABEL
            b'?' | b'<' | b'&' => {
                // Legacy tile and handler directives have no flag value in
                // the current PDVF_MASK_ALL. Do not discard them or pass
                // an invented view bit to the caller.
                log::warn!(
                    "PSGetPropertyDescriptionListFromString: unsupported legacy directive {}",
                    char::from(*first)
                );
                return Err(E_NOTIMPL);
            }
            _ => break,
        };
        entry = &entry[1..];
    }
    // A trailing ']' closes a tile column and is not part of the name.
    let name = entry.strip_suffix(']').unwrap_or(entry).trim();
    Ok((name, view_flags))
}

fn parse_entry(entry: &str) -> Result<PropertyDescInner, HRESULT> {
    let (name, mut view_flags) = entry_flags(entry)?;
    let desc = find_system_prop_by_name(name).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
    view_flags |= desc.view_flags();
    Ok(PropertyDescInner {
        desc,
        view_flags,
        primary: None,
    })
}

pub unsafe extern "win64" fn PSGetPropertyDescriptionListFromString(
    proplist: LPCWSTR,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || proplist.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let text = strings::from_wide(proplist);
    if !text
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("prop:"))
    {
        return E_INVALIDARG;
    }
    let mut entries = Vec::new();
    for entry in text[5..]
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match parse_entry(entry) {
            Ok(item) => entries.push(item),
            Err(hr) => return hr,
        }
    }
    create_list(entries, riid, out)
}

const PDTF_INCLUDEINFULLTEXTQUERY: u32 = 0x40;
const PDTF_ISVIEWABLE: u32 = 0x80;
const PDTF_ISQUERYABLE: u32 = 0x100;

// The built-in property descriptions have no external string resources.
// These English labels are also the columns offered by this shell. Parsing
// names are stored columns, but are not presentation names. Device keys are
// not search columns (see the SearchInfo for each System.Devices key).
fn column_label(desc: &SystemPropDesc) -> Option<&str> {
    if let Some(meta) = &desc.meta {
        return meta.label.as_deref();
    }
    Some(match desc.canonical_name.as_ref() {
        "System.ItemNameDisplay" => "Name",
        "System.ItemTypeText" => "Type",
        "System.Size" => "Size",
        "System.FileAttributes" => "Attributes",
        "System.DateModified" => "Date modified",
        "System.DateCreated" => "Date created",
        "System.DateAccessed" => "Date accessed",
        "System.FileName" => "Filename",
        "System.FileDescription" => "File description",
        "System.FileVersion" => "File version",
        "System.InternalName" => "Internal name",
        "System.OriginalFileName" => "Original filename",
        "System.Software.ProductName" => "Product name",
        "System.Trademarks" => "Trademarks",
        "System.Company" => "Company",
        "System.Copyright" => "Copyright",
        "System.FileExtension" => "File extension",
        "System.ItemPathDisplay" => "Path",
        "System.Media.Duration" => "Length",
        "System.Audio.EncodingBitrate" => "Bit rate",
        "System.Audio.SampleRate" => "Audio sample rate",
        "System.Audio.SampleSize" => "Audio sample size",
        "System.Video.FrameRate" => "Frame rate",
        "System.Video.FrameWidth" => "Frame width",
        "System.Video.FrameHeight" => "Frame height",
        "System.Image.HorizontalSize" => "Width",
        "System.Image.VerticalSize" => "Height",
        "System.PercentFull" => "Percent full",
        "System.Priority" => "Priority",
        "System.FlagStatus" => "Flag status",
        "System.Importance" => "Importance",
        "System.Rating" => "Rating",
        "System.Title" => "Title",
        "System.Author" => "Authors",
        "System.Keywords" => "Tags",
        "System.Comment" => "Comments",
        _ => return None,
    })
}

pub(super) fn type_flags(desc: &SystemPropDesc) -> u32 {
    if let Some(meta) = &desc.meta {
        return meta.type_flags;
    }
    let mut flags = PDTF_ISSYSTEMPROPERTY;
    if desc.vt & VT_VECTOR != 0 {
        flags |= PDTF_MULTIPLEVALUES;
    }
    if desc.fmtid != FMTID_SUMMARY_INFO
        && desc.fmtid != FMTID_APP_USER_MODEL
        && !desc.canonical_name.starts_with("System.PropList.")
        && !matches!(
            desc.canonical_name.as_ref(),
            "System.Devices.FriendlyName"
                | "System.Company"
                | "System.Copyright"
                | "System.InternalName"
                | "System.OriginalFileName"
                | "System.Trademarks"
                | "System.Priority"
                | "System.FlagStatus"
                | "System.Importance"
                | "System.Rating"
        )
    {
        flags |= PDTF_ISINNATE;
    } else {
        flags |= 0x200; // non-innate properties can be purged
    }
    if column_label(desc).is_some() {
        flags |= PDTF_ISVIEWABLE;
    }
    flags
}

fn matches_filter(desc: &SystemPropDesc, filter: i32) -> bool {
    let flags = type_flags(desc);
    match filter {
        0 => true,
        1 => flags & PDTF_ISSYSTEMPROPERTY != 0,
        2 => flags & PDTF_ISSYSTEMPROPERTY == 0,
        3 => flags & PDTF_ISVIEWABLE != 0,
        // The two Vista-only attributes default to false in modern
        // schemas. A search index entry alone sets neither attribute.
        4 => flags & (PDTF_ISVIEWABLE | PDTF_ISQUERYABLE) == PDTF_ISVIEWABLE | PDTF_ISQUERYABLE,
        5 => flags & PDTF_INCLUDEINFULLTEXTQUERY != 0,
        6 => metadata::search_flags(desc) & 2 != 0,
        _ => false,
    }
}

pub(super) unsafe extern "win64" fn display_name(
    this: *mut ComObj<PropertyDescInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let desc = &ComObj::inner(this).desc;
    let name = alloc_cotask_wide(column_label(desc).unwrap_or(&desc.canonical_name));
    out.write_unaligned(name);
    if name.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

pub(super) unsafe extern "win64" fn display_type(
    this: *mut ComObj<PropertyDescInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let desc = &ComObj::inner(this).desc;
    let kind = metadata::display_kind(desc);
    out.write_unaligned(kind);
    S_OK
}

pub unsafe extern "win64" fn PSEnumeratePropertyDescriptions(
    filter: i32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    if !(0..=6).contains(&filter) {
        return E_INVALIDARG;
    }
    let entries = schema::descriptions()
        .into_iter()
        .filter(|desc| matches_filter(desc, filter))
        .map(|desc| PropertyDescInner {
            view_flags: desc.view_flags(),
            primary: None,
            desc,
        })
        .collect();
    create_list(entries, riid, out)
}

pub(super) unsafe extern "win64" fn get_list(
    _this: *mut ComObj<PropertySystemInner>,
    text: LPCWSTR,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    PSGetPropertyDescriptionListFromString(text, riid.cast(), out)
}

pub(super) unsafe extern "win64" fn enumerate(
    _this: *mut ComObj<PropertySystemInner>,
    filter: i32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    PSEnumeratePropertyDescriptions(filter, riid.cast(), out)
}

// These accept arbitrary guest IPropertyDescription and IPropertyStore
// implementations. Do not downcast them to the in-process Rust structs.
unsafe fn store_value(
    store: *mut c_void,
    desc: *mut c_void,
    slot: usize,
    value: *const u8,
) -> HRESULT {
    if store.is_null() || desc.is_null() || value.is_null() {
        return E_POINTER;
    }
    let mut key = PropertyKey::default();
    let hr = com_call_slot(desc, 3, (&raw mut key) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    com_call_slot(store, slot, (&raw const key) as u64, value as u64, 0)
}

pub unsafe extern "win64" fn PSGetPropertyValue(
    store: *mut c_void,
    desc: *mut c_void,
    value: *mut u8,
) -> HRESULT {
    pv_init(value);
    store_value(store, desc, 5, value)
}

pub unsafe extern "win64" fn PSSetPropertyValue(
    store: *mut c_void,
    desc: *mut c_void,
    value: *const u8,
) -> HRESULT {
    store_value(store, desc, 6, value)
}

pub unsafe extern "win64" fn PSFormatPropertyValue(
    store: *mut c_void,
    desc: *mut c_void,
    flags: i32,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut value = [0u8; 24];
    let mut hr = PSGetPropertyValue(store, desc, value.as_mut_ptr());
    if hr >= 0 {
        // IPropertyDescription::FormatForDisplay
        hr = com_call_slot(
            desc,
            22,
            value.as_ptr() as u64,
            flags as u32 as u64,
            out as u64,
        );
    }
    let _ = PropVariantClear(value.as_mut_ptr());
    hr
}

mod display;
pub(super) use display::format_alloc;

pub unsafe extern "win64" fn PSFormatForDisplayAlloc(
    key: *const u8,
    value: *const u8,
    flags: i32,
    out: *mut *mut u16,
) -> HRESULT {
    let Some(key) = read_pkey(key) else {
        write_null_out(out);
        return E_POINTER;
    };
    // Unregistered keys use the VARTYPE to format the value.
    format_alloc(find_system_prop_by_key(key).as_ref(), value, flags, out)
}

pub unsafe extern "win64" fn PSFormatForDisplay(
    key: *const u8,
    value: *const u8,
    flags: i32,
    out: *mut u16,
    capacity: u32,
) -> HRESULT {
    if out.is_null() || capacity == 0 {
        return E_INVALIDARG;
    }
    out.write_unaligned(0);
    let mut text = std::ptr::null_mut();
    let hr = PSFormatForDisplayAlloc(key, value, flags, &mut text);
    if hr < 0 {
        return hr;
    }
    let length = strings::wcslen(text);
    let copied = length.min(capacity as usize - 1);
    std::ptr::copy_nonoverlapping(text.cast::<u8>(), out.cast(), copied * 2);
    out.add(copied).write_unaligned(0);
    CoTaskMemFree(text.cast());
    if copied != length {
        STRSAFE_E_INSUFFICIENT_BUFFER
    } else {
        hr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use std::ptr::{null, null_mut};

    #[test]
    fn builtins_are_unique_and_reverse_lookup_and_typed_interfaces_agree() {
        use std::collections::HashSet;
        unsafe {
            let mut seen = HashSet::new();
            for builtin in SYSTEM_PROPERTIES {
                let mut key = [0xccu8; 21];
                let pk = key.as_mut_ptr().add(1);
                let name = strings::to_wide_z(&builtin.canonical_name.to_ascii_lowercase());
                assert_eq!(PSGetPropertyKeyFromName(name.as_ptr(), pk), S_OK);
                assert!(
                    seen.insert(pk.cast::<[u8; 20]>().read_unaligned()),
                    "{}",
                    builtin.canonical_name
                );
                assert_eq!(read_pkey(pk).unwrap().pid, builtin.pid);
                let mut desc = null_mut();
                assert_eq!(
                    PSGetPropertyDescription(
                        pk,
                        IID_IPropertyDescription.to_bytes().as_ptr(),
                        &mut desc
                    ),
                    S_OK
                );
                let mut raw = [0xabu8; 4];
                assert_eq!(
                    com_call_slot(desc, 5, raw.as_mut_ptr().add(1) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(raw, [0xab, builtin.vt as u8, (builtin.vt >> 8) as u8, 0xab]);
                let mut text = null_mut::<u16>();
                assert_eq!(com_call_slot(desc, 4, (&raw mut text) as u64, 0, 0), S_OK);
                com_call_release(desc);
                assert_eq!(strings::from_wide(text), builtin.canonical_name);
                CoTaskMemFree(text.cast());
            }
        }
    }

    #[test]
    fn list_slots_retain_per_entry_flags_and_descriptions_outlive_the_list() {
        unsafe {
            let list_iid = IID_IPropertyDescriptionList.to_bytes();
            let desc_iid = IID_IPropertyDescription.to_bytes();
            let text = strings::to_wide_z("prop:0*/System.Title;2System.Size];");
            let mut list = null_mut();
            let mut sys = null_mut();
            let mut desc = null_mut::<c_void>();
            assert_eq!(
                PSGetPropertySystem(IID_IPropertySystem.to_bytes().as_ptr(), &mut sys),
                S_OK
            );
            let get = PSGetPropertyDescriptionListFromString
                as unsafe extern "win64" fn(LPCWSTR, *const u8, *mut *mut c_void) -> HRESULT;
            assert_eq!(
                crate::lookup("propsys.dll", "PSGetPropertyDescriptionListFromString"),
                Some(get as *const ())
            );
            assert_eq!(
                get(text.as_ptr(), list_iid.as_ptr(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                get(text.as_ptr(), desc_iid.as_ptr(), &mut list),
                E_NOINTERFACE
            );
            assert!(list.is_null());
            assert_eq!(
                get(
                    strings::to_wide_z("prop:System.Missing").as_ptr(),
                    list_iid.as_ptr(),
                    &mut list
                ),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(list.is_null());
            for prefix in ['?', '<', '&'] {
                let mixed = strings::to_wide_z(&format!("prop:System.Size;{prefix}System.Title"));
                list = 1usize as *mut c_void;
                assert_eq!(get(mixed.as_ptr(), list_iid.as_ptr(), &mut list), E_NOTIMPL);
                assert!(list.is_null(), "partial list escaped for {prefix}");
            }
            assert_eq!(
                com_call_slot(
                    sys,
                    5,
                    text.as_ptr() as u64,
                    list_iid.as_ptr() as u64,
                    (&raw mut list) as u64
                ),
                S_OK
            );
            let mut raw = [0u8; 5];
            let count = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(com_call_slot(list, 3, count as u64, 0, 0), S_OK);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(
                com_call_slot(list, 4, 2, desc_iid.as_ptr() as u64, (&raw mut desc) as u64),
                E_INVALIDARG
            );
            assert!(desc.is_null());
            assert_eq!(
                com_call_slot(list, 4, 0, desc_iid.as_ptr() as u64, (&raw mut desc) as u64),
                S_OK
            );
            com_call_release(list);
            let mut flags = 0u32;
            assert_eq!(com_call_slot(desc, 9, (&raw mut flags) as u64, 0, 0), S_OK);
            assert_eq!(flags, 0x1e2);
            assert_eq!(
                com_call_slot(desc, 8, u32::MAX as u64, (&raw mut flags) as u64, 0),
                S_OK
            );
            assert_eq!(flags, PDTF_ISVIEWABLE | PDTF_ISSYSTEMPROPERTY | 0x200);
            let mut name = null_mut::<u16>();
            assert_eq!(com_call_slot(desc, 6, (&raw mut name) as u64, 0, 0), S_OK);
            assert_eq!(strings::from_wide(name), "Title");
            CoTaskMemFree(name.cast());
            let mut key = PropertyKey::default();
            assert_eq!(com_call_slot(desc, 3, (&raw mut key) as u64, 0, 0), S_OK);
            assert_eq!(
                key,
                PropertyKey {
                    fmtid: FMTID_SUMMARY_INFO,
                    pid: 2
                }
            );
            com_call_release(desc);
            for (filter, n) in [
                (0, SYSTEM_PROPERTIES.len()),
                (1, SYSTEM_PROPERTIES.len()),
                (2, 0),
                (3, 36), // Includes the viewable System.ItemTypeText column.
                (4, 0),
                (5, 0),
                (6, 31),
            ] {
                assert_eq!(
                    com_call_slot(
                        sys,
                        6,
                        filter,
                        list_iid.as_ptr() as u64,
                        (&raw mut list) as u64
                    ),
                    S_OK
                );
                assert_eq!(com_call_slot(list, 3, count as u64, 0, 0), S_OK);
                assert_eq!(count.read_unaligned() as usize, n);
                com_call_release(list);
            }
            assert_eq!(
                PSEnumeratePropertyDescriptions(-1, list_iid.as_ptr(), &mut list),
                E_INVALIDARG
            );
            assert!(list.is_null());
            com_call_release(sys);
        }
    }

    #[test]
    fn built_in_device_keys_are_distinct_and_roundtrip_with_their_correct_types() {
        for desc in SYSTEM_PROPERTIES {
            let found = find_system_prop_by_key(PropertyKey {
                fmtid: desc.fmtid,
                pid: desc.pid,
            })
            .unwrap();
            assert_eq!(found.canonical_name, desc.canonical_name);
            assert_eq!(
                find_system_prop_by_name(desc.canonical_name).unwrap().vt,
                desc.vt
            );
        }
        let friendly = find_system_prop_by_name("System.Devices.FriendlyName").unwrap();
        assert_eq!((friendly.fmtid, friendly.pid), (FMTID_DEV_MODEL, 12288));
        let model = find_system_prop_by_name("System.Devices.ModelName").unwrap();
        assert_eq!((model.fmtid, model.pid), (FMTID_DEV_MODEL, 8194));
        assert_eq!(type_flags(&model), PDTF_ISINNATE | PDTF_ISSYSTEMPROPERTY);
        assert!(!matches_filter(&model, 6));
        assert_eq!(
            find_system_prop_by_name("System.Devices.DeviceCapabilities")
                .unwrap()
                .vt,
            VT_UI4
        );
        let parsing = find_system_prop_by_name("System.ParsingName").unwrap();
        assert!(matches_filter(&parsing, 6));
        assert!(!matches_filter(&parsing, 3));
    }

    #[test]
    fn store_helpers_roundtrip_value_and_dispatch_description_formatter() {
        unsafe {
            let mut desc = null_mut::<c_void>();
            let mut store = null_mut();
            assert_eq!(
                PSGetPropertyDescriptionByName(
                    strings::to_wide_z("System.Title").as_ptr(),
                    IID_IPropertyDescription.to_bytes().as_ptr(),
                    &mut desc,
                ),
                S_OK
            );
            assert_eq!(
                PSCreateMemoryPropertyStore(IID_IPropertyStore.to_bytes().as_ptr(), &mut store),
                S_OK
            );
            let mut data = [0u8; 25];
            let pv = data.as_mut_ptr().add(1);
            let mut text = null_mut();
            assert_eq!(PSGetPropertyValue(null_mut(), desc, pv), E_POINTER);
            assert_eq!(PSSetPropertyValue(store, desc, null()), E_POINTER);
            assert_eq!(PSFormatPropertyValue(store, desc, 0, &mut text), S_FALSE);
            assert!(!text.is_null());
            assert_eq!(text.read_unaligned(), 0);
            CoTaskMemFree(text.cast());
            assert_eq!(
                InitPropVariantFromString(strings::to_wide_z("first").as_ptr(), pv),
                S_OK
            );
            assert_eq!(PSSetPropertyValue(store, desc, pv), S_OK);
            assert_eq!(PropVariantClear(pv), S_OK);
            assert_eq!(PSGetPropertyValue(store, desc, pv), S_OK);
            assert_eq!(PSFormatPropertyValue(store, desc, 0, &mut text), S_OK);
            assert_eq!(strings::from_wide(text), "first");
            CoTaskMemFree(text.cast());
            let mut raw = [0u8; 7];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            let key = PropertyKey {
                fmtid: FMTID_SUMMARY_INFO,
                pid: 2,
            };
            assert_eq!(
                PSFormatForDisplay((&raw const key).cast(), pv, 0, out, 3),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(strings::from_wide(out), "fi");
            assert_eq!(PropVariantClear(pv), S_OK);
            com_call_release(desc);
            com_call_release(store);
        }
    }
}
