//! Pointer and OBJREF monikers. Adapted from Wine 12.0-rc2
//! dlls/ole32/pointermoniker.c and tests/moniker.c. Copyright 1999 Noomen
//! Hamza, 2008 Robert Shearman for CodeWeavers. LGPL-2.1-or-later.
//! The text representation follows Microsoft's CreateObjrefMoniker contract.
//! Only same-runtime live transfer records are accepted.

use super::*;
use crate::misc::{combase, crypt32};

const DISPLAY_BYTES: usize = 68;
const ENCODED: usize = DISPLAY_BYTES.div_ceil(3) * 4;

pub(in crate::misc) fn objref_target(object: Interface) -> Option<Option<Arc<ComPtr>>> {
    match &*local(object)? {
        Form::Objref(value) => Some(value.clone()),
        _ => None,
    }
}

pub(in crate::misc) fn pointer_target(object: Interface) -> Option<Option<Arc<ComPtr>>> {
    match &*local(object)? {
        Form::Pointer(value) => Some(value.clone()),
        _ => None,
    }
}

pub(in crate::misc) fn objref_from_target(target: ComPtr) -> ComPtr {
    make(Form::Objref(Some(Arc::new(target))))
}

pub(in crate::misc) fn pointer_from_target(target: ComPtr) -> ComPtr {
    make(Form::Pointer(Some(Arc::new(target))))
}

pub unsafe extern "win64" fn CreateObjrefMoniker(target: Interface, out: Output) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = prepare(out) {
        return hr;
    }
    let value = if target.is_null() {
        Ok(make(Form::Objref(None)))
    } else {
        retain(target).map(objref_from_target)
    };
    finish(out, value)
}

unsafe fn encode(bytes: &[u8; DISPLAY_BYTES]) -> Hr<[u16; ENCODED + 1]> {
    // CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF
    let mut text = [0; ENCODED + 1];
    let mut n = text.len() as u32;
    if crypt32::CryptBinaryToStringW(
        bytes.as_ptr(),
        DISPLAY_BYTES as u32,
        0x40000001,
        text.as_mut_ptr(),
        &mut n,
    ) == 0
        || n as usize != ENCODED
    {
        Err(E_FAIL)
    } else {
        Ok(text)
    }
}

pub(super) unsafe fn display_name_for_target(
    value: Option<&ComPtr>,
    out: *mut *mut u16,
) -> HRESULT {
    let Some(target) = value else {
        return E_UNEXPECTED;
    };
    let packet = match combase::interface::marshal_display_target(target.as_ptr()) {
        Ok(packet) => packet,
        Err(hr) => return hr,
    };
    let hr = match encode(&packet) {
        Ok(text) => {
            let mut result: Vec<_> = "OBJREF:".encode_utf16().collect();
            result.extend_from_slice(&text[..ENCODED]);
            allocate_text(&result, out)
        }
        Err(hr) => hr,
    };
    if hr < 0 {
        let _ = combase::interface::release_display_target(&packet);
    }
    hr
}

pub(in crate::misc::ole32::moniker) unsafe fn parse_objref(encoded: &[u16]) -> Hr<ComPtr> {
    // Validate size, canonical alphabet and padding before consuming a
    // one-shot local packet. Never treat the base64 payload as a pointer.
    let encoded = encoded.strip_suffix(&[b':' as u16]).unwrap_or(encoded);
    if encoded.len() != ENCODED {
        return Err(MK_E_SYNTAX);
    }
    let mut packet = [0; DISPLAY_BYTES];
    let mut len = packet.len() as u32;
    if crypt32::CryptStringToBinaryW(
        encoded.as_ptr(),
        encoded.len() as u32,
        1,
        packet.as_mut_ptr(),
        &mut len,
        null_mut(),
        null_mut(),
    ) == 0
        || len as usize != DISPLAY_BYTES
        || &encode(&packet)?[..ENCODED] != encoded
    {
        return Err(MK_E_SYNTAX);
    }
    combase::interface::unmarshal_display_target(&packet).map(objref_from_target)
}

unsafe fn target(this: Interface) -> Hr<Arc<ComPtr>> {
    match &*snapshot(from_rot(this)) {
        Form::Objref(Some(value)) | Form::Pointer(Some(value)) => Ok(value.clone()),
        _ => Err(E_UNEXPECTED),
    }
}

unsafe extern "win64" fn class_id(
    this: Interface,
    _iid: *const Guid,
    _object: Interface,
    _context: u32,
    _data: Interface,
    _flags: u32,
    out: *mut Guid,
) -> HRESULT {
    get_class_id(from_rot(this), out)
}

unsafe extern "win64" fn size(
    this: Interface,
    _iid: *const Guid,
    _object: Interface,
    context: u32,
    data: Interface,
    flags: u32,
    out: *mut u32,
) -> HRESULT {
    let value = match target(this) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    combase::CoGetMarshalSizeMax(out, &IID_IUnknown, value.as_ptr(), context, data, flags)
}

unsafe extern "win64" fn marshal(
    this: Interface,
    stream: Interface,
    _iid: *const Guid,
    _object: Interface,
    context: u32,
    data: Interface,
    flags: u32,
) -> HRESULT {
    let value = match target(this) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    combase::CoMarshalInterface(stream, &IID_IUnknown, value.as_ptr(), context, data, flags)
}

unsafe extern "win64" fn unmarshal(
    this: Interface,
    stream: Interface,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(iid) {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    let object = from_rot(this);
    let Some(keep_alive) = ComPtr::retain(object.cast()) else {
        return E_UNEXPECTED;
    };
    let mut result = null_mut();
    let hr = combase::CoUnmarshalInterface(stream, &IID_IUnknown, &mut result);
    let value = match owned(hr, result) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if value.as_ptr() == object.cast() {
        return E_INVALIDARG;
    }
    let replacement = if matches!(&*snapshot(object), Form::Objref(_)) {
        Form::Objref(Some(Arc::new(value)))
    } else {
        Form::Pointer(Some(Arc::new(value)))
    };
    replace(object, replacement);
    finish(out, keep_alive.query_interface(&iid))
}

unsafe fn replace(object: This, replacement: Form) {
    let state = &ComObj::inner(object).state;
    let old = std::mem::replace(
        &mut *state.lock().unwrap_or_else(|e| e.into_inner()),
        Arc::new(replacement),
    );
    drop(old);
}

unsafe extern "win64" fn release_data(_this: Interface, stream: Interface) -> HRESULT {
    combase::CoReleaseMarshalData(stream)
}

unsafe extern "win64" fn disconnect(this: Interface, reserved: u32) -> HRESULT {
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let object = from_rot(this);
    let empty = match &*snapshot(object) {
        Form::Objref(_) => Form::Objref(None),
        Form::Pointer(_) => Form::Pointer(None),
        _ => return E_UNEXPECTED,
    };
    replace(object, empty);
    S_OK
}

pub(super) fn vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            rot_qi as *const () as usize,
            rot_add as *const () as usize,
            rot_release as *const () as usize,
            class_id as *const () as usize,
            size as *const () as usize,
            marshal as *const () as usize,
            unmarshal as *const () as usize,
            release_data as *const () as usize,
            disconnect as *const () as usize,
        ]
    })
}
