//! IMimePropertySet property masks and row attributes. Microsoft Learn,
//! MIMEPROPINFO and IMimePropertySet::SetPropInfo. ABI adapted from Wine
//! 12.0-rc2 include/mimeole.idl, Copyright 2007 Robert Shearman for
//! CodeWeavers, LGPL-2.1-or-later.

use super::*;

const PIM_CHARSET: DWORD = 1;
const PIM_ENCODINGTYPE: DWORD = 2;
const PIM_ROWNUMBER: DWORD = 4;
const PIM_FLAGS: DWORD = 8;
const PIM_PROPID: DWORD = 16;
const PIM_VALUES: DWORD = 32;
const PIM_VTDEFAULT: DWORD = 64;
const PIM_VTCURRENT: DWORD = 128;
const IET_RFC1522: DWORD = 8;

#[derive(Clone, Copy)]
pub(super) struct Attributes {
    pub(super) kind: u16,
    pub(super) charset: Option<usize>,
    pub(super) encoding: DWORD,
}

impl Default for Attributes {
    fn default() -> Self {
        Self {
            kind: VT_LPSTR,
            charset: None,
            encoding: IET_BINARY,
        }
    }
}

#[repr(C)]
pub(in super::super) struct Info {
    mask: DWORD,
    charset: HCHARSET,
    encoding: DWORD,
    number: DWORD,
    flags: DWORD,
    id: DWORD,
    count: DWORD,
    default_vt: u16,
    current_vt: u16,
}

const _: () = {
    assert!(size_of::<Info>() == 40);
    assert!(std::mem::offset_of!(Info, charset) == 8);
    assert!(std::mem::offset_of!(Info, current_vt) == 38);
};

type Body = *mut ComObj<MimeBodyInner>;

pub(in super::super) unsafe extern "win64" fn get(
    this: Body,
    name: LPCSTR,
    out: *mut Info,
) -> HRESULT {
    if this.is_null() || name.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let name = match properties::header_name(name) {
        Ok(name) => name,
        Err(MIME_E_INVALID_HEADER_NAME) => return MIME_E_NOT_FOUND,
        Err(hr) => return hr,
    };
    let state = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut rows = state.props.items.iter().filter(|r| r.matches(Some(&name)));
    let Some(row) = rows.next() else {
        return MIME_E_NOT_FOUND;
    };
    let (id, definition) = match schema::definition(&row.name) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    // Never read or overwrite padding or any field omitted by dwMask.
    let mask = ptr::addr_of!((*out).mask).read_unaligned();
    if mask & PIM_CHARSET != 0 {
        let charset = row.attrs.charset.unwrap_or(state.charset);
        ptr::addr_of_mut!((*out).charset).write_unaligned(charset as HCHARSET);
    }
    if mask & PIM_ENCODINGTYPE != 0 {
        ptr::addr_of_mut!((*out).encoding).write_unaligned(row.attrs.encoding);
    }
    if mask & PIM_ROWNUMBER != 0 {
        ptr::addr_of_mut!((*out).number).write_unaligned(row.number);
    }
    if mask & PIM_FLAGS != 0 {
        ptr::addr_of_mut!((*out).flags).write_unaligned(definition.flags);
    }
    if mask & PIM_PROPID != 0 {
        ptr::addr_of_mut!((*out).id).write_unaligned(id);
    }
    if mask & PIM_VALUES != 0 {
        ptr::addr_of_mut!((*out).count).write_unaligned((1 + rows.count()) as DWORD);
    }
    if mask & PIM_VTDEFAULT != 0 {
        ptr::addr_of_mut!((*out).default_vt).write_unaligned(definition.kind);
    }
    if mask & PIM_VTCURRENT != 0 {
        ptr::addr_of_mut!((*out).current_vt).write_unaligned(row.attrs.kind);
    }
    S_OK
}

pub(in super::super) unsafe extern "win64" fn set(
    this: Body,
    name: LPCSTR,
    input: *const Info,
) -> HRESULT {
    if this.is_null()
        || name.is_null()
        || input.is_null()
        || inaccessible(input as usize, size_of::<Info>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let name = match properties::header_name(name) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let mask = ptr::addr_of!((*input).mask).read_unaligned();
    if mask & !(PIM_CHARSET | PIM_ENCODINGTYPE | PIM_ROWNUMBER) != 0 {
        return E_INVALIDARG;
    }
    let mut state = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    let fallback = state.charset;
    let Some(row) = state
        .props
        .items
        .iter_mut()
        .find(|r| r.matches(Some(&name)))
    else {
        return MIME_E_NOT_FOUND;
    };
    if mask == 0 {
        return S_OK;
    }
    if mask & (PIM_CHARSET | PIM_ENCODINGTYPE) != 0 {
        let mut attrs = row.attrs;
        if mask & PIM_CHARSET != 0 {
            let cs = ptr::addr_of!((*input).charset).read_unaligned();
            if !cs.is_null()
                && charset_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_info(cs)
                    .is_none()
            {
                return MIME_E_INVALID_HANDLE;
            }
            attrs.charset = (!cs.is_null()).then_some(cs as usize);
        }
        if mask & PIM_ENCODINGTYPE != 0 {
            let encoding = ptr::addr_of!((*input).encoding).read_unaligned();
            if !matches!(encoding, IET_BINARY | IET_RFC1522) {
                log::warn!(
                    "inetcomm IMimePropertySet::SetPropInfo unsupported encoding {encoding}"
                );
                return E_INVALIDARG;
            }
            attrs.encoding = encoding;
        }
        let value = match row.plain() {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        let cs = attrs.charset.unwrap_or(fallback) as HCHARSET;
        if let Err(hr) = headers::encode_property_as(&value, cs, attrs.encoding) {
            return hr;
        }
        row.value = Value::Text(value);
        row.attrs = attrs;
    }
    if mask & PIM_ROWNUMBER != 0 {
        row.number = ptr::addr_of!((*input).number).read_unaligned();
        state.props.items.sort_by_key(|row| row.number);
    }
    state.props.changed();
    state.dirty = true;
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;

    #[test]
    fn masked_attributes_use_exact_unaligned_layout_and_validate_before_mutation() {
        unsafe {
            let mut body = ptr::null_mut();
            assert_eq!(MimeOleCreateBody(&mut body), S_OK);
            let subject = 5usize as LPCSTR;
            let mut storage = [0xabu8; 42];
            let raw = storage.as_mut_ptr().add(1);
            let info = raw.cast::<Info>();
            let mask = raw.cast::<DWORD>();
            assert_eq!(get(body.cast(), ptr::null(), info), E_INVALIDARG);
            assert_eq!(get(body.cast(), subject, info), MIME_E_NOT_FOUND);
            assert_eq!(MimeOleSetPropA(body, subject, 0, b"abc\0".as_ptr()), S_OK);
            mask.write_unaligned(PIM_PROPID | PIM_VTCURRENT);
            assert_eq!(
                com_call_slot_raw(body, 9, &[subject as u64, info as u64]),
                Some(0)
            );
            assert_eq!(ptr::addr_of!((*info).id).read_unaligned(), 5);
            assert_eq!(ptr::addr_of!((*info).current_vt).read_unaligned(), VT_LPSTR);
            assert_eq!(ptr::addr_of!((*info).count).read_unaligned(), 0xabababab);
            assert_eq!(raw.add(4).read(), 0xab);
            assert_eq!(set(body.cast(), subject, info), E_INVALIDARG);
            mask.write_unaligned(PIM_CHARSET | PIM_ROWNUMBER);
            ptr::addr_of_mut!((*info).charset).write_unaligned(usize::MAX as HCHARSET);
            ptr::addr_of_mut!((*info).number).write_unaligned(12);
            assert_eq!(set(body.cast(), subject, info), MIME_E_INVALID_HANDLE);
            mask.write_unaligned(PIM_ENCODINGTYPE);
            ptr::addr_of_mut!((*info).encoding).write_unaligned(2);
            assert_eq!(set(body.cast(), subject, info), E_INVALIDARG);
            mask.write_unaligned(0xff);
            assert_eq!(get(body.cast(), subject, info), S_OK);
            assert_eq!(ptr::addr_of!((*info).number).read_unaligned(), 1);
            assert_eq!(ptr::addr_of!((*info).encoding).read_unaligned(), IET_BINARY);
            assert_eq!(ptr::addr_of!((*info).count).read_unaligned(), 1);
            let mut cs = ptr::null_mut();
            assert_eq!(MimeOleFindCharset(b"utf-8\0".as_ptr(), &mut cs), S_OK);
            mask.write_unaligned(PIM_CHARSET | PIM_ENCODINGTYPE | PIM_ROWNUMBER);
            ptr::addr_of_mut!((*info).charset).write_unaligned(cs);
            ptr::addr_of_mut!((*info).number).write_unaligned(42);
            ptr::addr_of_mut!((*info).encoding).write_unaligned(IET_RFC1522);
            assert_eq!(
                com_call_slot_raw(body, 10, &[subject as u64, info as u64]),
                Some(0)
            );
            let mut result = ptr::null_mut();
            assert_eq!(MimeOleGetPropA(body, subject, 1, &mut result), S_OK);
            assert_eq!(strings::from_ansi(result), "=?utf-8?B?YWJj?=");
            CoTaskMemFree(result.cast());
            mask.write_unaligned(0xff);
            assert_eq!(get(body.cast(), subject, info), S_OK);
            assert_eq!(ptr::addr_of!((*info).number).read_unaligned(), 42);
            assert_eq!(ptr::addr_of!((*info).charset).read_unaligned(), cs);
            assert_eq!((storage[0], storage[41]), (0xab, 0xab));
            assert_eq!(com_call_release(body), 0);
        }
    }

    #[test]
    fn custom_definition_changes_have_real_row_and_parameter_effects() {
        unsafe {
            let mut object = ptr::null_mut();
            let mut body = ptr::null_mut();
            assert_eq!(MimeOleGetPropertySchema(&mut object), S_OK);
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut body), S_OK);
            let schema = object.cast();
            let name = b"X-Local-Schema-Metadata\0".as_ptr();
            let mut id = 0;
            assert_eq!(
                schema_register_property(schema, name, 0x80, 1, VT_LPSTR, &mut id),
                properties::MIME_E_INVALID_PROP_FLAGS
            );
            assert_eq!(
                schema_register_property(schema, name, 0x20, 1, VT_LPSTR, &mut id),
                E_NOTIMPL
            );
            assert_eq!(
                schema_register_property(schema, 1usize as LPCSTR, 0, 1, VT_LPSTR, &mut id),
                E_INVALIDARG
            );
            assert_eq!(
                schema_register_property(schema, name, 0, 1, VT_LPSTR, &mut id),
                S_OK
            );
            assert!(id >= 0x100);
            assert_eq!(
                schema_modify_property(schema, name, schema::MPF_HASPARAMS, 60, VT_LPWSTR),
                S_OK
            );
            assert_eq!(
                MimeOleSetPropA(body, id as LPCSTR, 0, b"raw; x=test\0".as_ptr()),
                S_OK
            );
            let mut info: Info = std::mem::zeroed();
            info.mask = 0xff;
            assert_eq!(get(body.cast(), name, &mut info), S_OK);
            assert_eq!((info.id, info.count, info.number), (id, 1, 60));
            assert_eq!((info.default_vt, info.current_vt), (VT_LPWSTR, VT_LPSTR));
            assert_eq!(info.flags, schema::MPF_HASPARAMS);
            let mut pv: PROPVARIANT_MINI = std::mem::zeroed();
            assert_eq!(body_get_prop(body.cast(), name, 0, &mut pv), S_OK);
            assert_eq!(pv.vt, VT_LPWSTR);
            assert_eq!(strings::from_wide(pv.val_lo as LPWSTR), "raw; x=test");
            CoTaskMemFree(pv.val_lo as LPVOID);
            let mut n = 0u32;
            let mut array = ptr::null_mut();
            assert_eq!(parameters::get(body.cast(), name, &mut n, &mut array), S_OK);
            assert_eq!(n, 1);
            assert_eq!(parameters::free(ptr::null_mut(), n, array, 1), S_OK);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(com_call_release(body), 0);
        }
    }
}
