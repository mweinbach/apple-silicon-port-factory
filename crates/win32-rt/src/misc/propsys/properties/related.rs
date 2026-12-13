// IPropertyDescription2, IPropertyDescriptionAliasInfo and
// IPropertyDescriptionRelatedPropertyInfo per Wine 12.0-rc2
// include/propsys.idl, Copyright 2009 Maarten Lankhorst.
// Microsoft Learn schema elements aliasInfo, relatedProperty and image.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::ComPtr;

const IID_IMAGE: Guid = guid("57d2eded-5062-400e-b107-5dae79fe57a6");
const IID_ALIAS: Guid = guid("f67104fc-2af9-46fd-b32d-243c1404f3d1");
const IID_RELATED: Guid = guid("507393f4-2a3d-4a60-b59e-d9c75716c2dd");
type This = *mut ComObj<PropertyDescInner>;

// Each of these interfaces extends the 24-slot IPropertyDescription
// prefix, with conflicting uses of slot 24. An extension retains the
// controlling object and shares the immutable metadata. All queries for
// IUnknown go back to that object, regardless of the extension in use.
fn table(iid: Guid) -> Option<*const usize> {
    static IMAGE: OnceLock<[usize; 25]> = OnceLock::new();
    static ALIAS: OnceLock<[usize; 26]> = OnceLock::new();
    static RELATED: OnceLock<[usize; 25]> = OnceLock::new();

    fn extend<const N: usize>(extra: &[usize]) -> [usize; N] {
        let mut result = [0; N];
        let base = unsafe { std::slice::from_raw_parts(prop_desc_vtbl(), 24) };
        result[..24].copy_from_slice(base);
        result[24..].copy_from_slice(extra);
        result
    }
    if iid == IID_IMAGE {
        Some(register_vtable_once(&IMAGE, || {
            extend(&[image_for_value as *const () as usize])
        }))
    } else if iid == IID_ALIAS {
        Some(register_vtable_once(&ALIAS, || {
            extend(&[
                sort_by_alias as *const () as usize,
                additional_aliases as *const () as usize,
            ])
        }))
    } else if iid == IID_RELATED {
        Some(register_vtable_once(&RELATED, || {
            extend(&[related as *const () as usize])
        }))
    } else {
        None
    }
}

pub(in crate::misc::propsys) unsafe fn query(
    this: This,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let current = ComObj::inner(this);
    let primary = current.primary.as_ref().map_or(this, |p| p.as_ptr().cast());
    let Some(vtable) = table(iid) else {
        return qi_helper(
            primary,
            riid,
            out,
            &[IID_IPropertyDescription, metadata::IID_SEARCH],
        );
    };
    let ptr = if (*this).vtbl == vtable {
        com_add_ref(this);
        this
    } else {
        let Some(owner) = ComPtr::retain(primary.cast()) else {
            return E_POINTER;
        };
        ComObj::new(
            vtable,
            PropertyDescInner {
                desc: current.desc.clone(),
                view_flags: current.view_flags,
                primary: Some(owner),
            },
        )
    };
    out.write_unaligned(ptr.cast());
    S_OK
}

unsafe extern "win64" fn image_for_value(
    this: This,
    value: *const u8,
    out: *mut LPWSTR,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if value.is_null() {
        return E_INVALIDARG;
    }
    let Some(list) = ComObj::inner(this).desc.enumeration() else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let index = match list.find(value) {
        Ok(Some(index)) => index,
        Ok(None) => return TYPE_E_ELEMENTNOTFOUND,
        Err(hr) => return hr,
    };
    let Some(reference) = list.entries[index].image.as_deref() else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let copy = alloc_cotask_wide(reference);
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(copy);
    S_OK
}

// Resolve names when the client requests them. A schema can refer to a
// property published by a different schema that was loaded later.
unsafe fn by_name(name: Option<&str>, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let Some(desc) = name.and_then(find_system_prop_by_name) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    create_propdesc(desc, riid, out)
}

unsafe extern "win64" fn sort_by_alias(
    this: This,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let name = ComObj::inner(this)
        .desc
        .meta
        .as_ref()
        .and_then(|m| m.sort_alias.as_deref());
    by_name(name, riid, out)
}

unsafe extern "win64" fn additional_aliases(
    this: This,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let Some(text) = ComObj::inner(this)
        .desc
        .meta
        .as_ref()
        .and_then(|m| m.extra_aliases.as_deref())
    else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    PSGetPropertyDescriptionListFromString(strings::to_wide_z(text).as_ptr(), riid.cast(), out)
}

unsafe extern "win64" fn related(
    this: This,
    relationship: LPCWSTR,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if relationship.is_null() {
        write_null_out(out);
        return E_POINTER;
    }
    let key = strings::from_wide(relationship).to_ascii_lowercase();
    let target = ComObj::inner(this)
        .desc
        .meta
        .as_ref()
        .and_then(|m| m.related.get(&key))
        .map(String::as_str);
    by_name(target, riid, out)
}
