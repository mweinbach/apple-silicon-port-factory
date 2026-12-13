//! MF capture device enumeration and activation. The capture MMDevice
//! list and the shared WASAPI client below implement the runtime's
//! read-only, paced, silent input policy. No recording session is opened.
//!
//! Enumeration and ABI follow Wine 12.0-rc2 dlls/mf/main.c (Austin English,
//! 2015), sac.c (Paul Gofman for CodeWeavers, 2024), and tests/mf.c
//! (Nikolay Sivov, 2017), LGPL-2.1-or-later.
//! Roles and activation follow Microsoft's mfidl.h.
//! https://learn.microsoft.com/windows/win32/api/mfidl/nf-mfidl-mfcreatedevicesourceactivate
use super::{check_hr, receive_com};
use crate::audio::mmdevapi::{refresh_capture, Endpoint as AudioEndpoint};
use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, write_null_out, ComPtr, Guid,
};
use crate::misc::mfplat::{
    mft_enum::create_activate_with_attrs_factory, E_UNEXPECTED, MF_E_ATTRIBUTENOTFOUND,
    MF_E_NOT_FOUND,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT, S_OK};
use std::{ffi::c_void, ptr::null_mut, sync::Arc};

mod source;
type Object = *mut c_void;
const SOURCE_TYPE: Guid = guid("c60ac5fe-252a-478f-a0ef-bc8fa5f7cad3");
const AUDIO: Guid = guid("14dd9a1c-7cff-41be-b1b9-ba1ac6ecb571");
const VIDEO: Guid = guid("8ac3587a-4ae7-42d8-99e0-0a6013eef90f");
const ROLE: Guid = guid("bc9d118e-8c67-4a18-85d4-12d300400552");
const ENDPOINT_ID: Guid = guid("30da9258-feb9-47a7-a453-763a7a8e1c5f");
const FRIENDLY_NAME: Guid = guid("60d0e559-52f8-4fa2-bbce-acdb34a8ec01");
const AUDIO_LINK: Guid = guid("98d24b5e-5930-4614-b5a1-f600f9355a78");
const VIDEO_LINK: Guid = guid("58f0aad8-22bf-4f8a-bb3d-d2c4978c6e2f");
const MF_E_NO_CAPTURE_DEVICES_AVAILABLE: HRESULT = 0xc00d_abe0u32 as HRESULT;

unsafe fn source_type(attrs: Object) -> Result<Guid, HRESULT> {
    let mut kind = Guid::ZERO;
    check_hr(com_call_slot(
        attrs,
        10,
        &SOURCE_TYPE as *const _ as u64,
        &mut kind as *mut _ as u64,
        0,
    ))?;
    if kind != AUDIO && kind != VIDEO {
        return Err(E_INVALIDARG);
    }
    Ok(kind)
}

unsafe fn role(attrs: Object) -> Result<Option<u32>, HRESULT> {
    let mut value = 0u32;
    let hr = com_call_slot(
        attrs,
        7,
        &ROLE as *const _ as u64,
        &mut value as *mut _ as u64,
        0,
    );
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    check_hr(hr)?;
    if value > 2 {
        return Err(E_INVALIDARG);
    }
    Ok(Some(value))
}

unsafe fn get_string(attrs: Object, key: &Guid) -> Result<Option<String>, HRESULT> {
    let key = key as *const _ as u64;
    let mut len = 0u32;
    let hr = com_call_slot(attrs, 11, key, &mut len as *mut _ as u64, 0);
    if hr == MF_E_ATTRIBUTENOTFOUND {
        return Ok(None);
    }
    check_hr(hr)?;
    if len == 0 || len > 32767 {
        return Err(E_INVALIDARG);
    }
    let mut bytes = vec![0u16; len as usize + 1];
    let args = [
        key,
        bytes.as_mut_ptr() as u64,
        bytes.len() as u64,
        &mut len as *mut _ as u64,
    ];
    check_hr(com_call_slot_raw(attrs, 12, &args).ok_or(E_UNEXPECTED)? as HRESULT)?;
    if len == 0 || len as usize >= bytes.len() || bytes[len as usize] != 0 {
        return Err(E_INVALIDARG);
    }
    bytes.truncate(len as usize);
    if bytes.contains(&0) {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&bytes)
        .map(Some)
        .map_err(|_| E_INVALIDARG)
}

unsafe fn set_string(attrs: Object, key: &Guid, value: &str) -> Result<(), HRESULT> {
    let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
    check_hr(com_call_slot(
        attrs,
        25,
        key as *const _ as u64,
        text.as_ptr() as u64,
        0,
    ))
}

struct Selection {
    id: Option<String>,
    role: Option<u32>,
}

impl Selection {
    unsafe fn from_attrs(attrs: Object) -> Result<Self, HRESULT> {
        if source_type(attrs)? == VIDEO {
            // There is no camera provider in the guest device catalog.
            get_string(attrs, &VIDEO_LINK)?.ok_or(MF_E_ATTRIBUTENOTFOUND)?;
            return Err(MF_E_NO_CAPTURE_DEVICES_AVAILABLE);
        }
        let id = get_string(attrs, &ENDPOINT_ID)?;
        let role = role(attrs)?;
        if id.is_some() && role.is_some() {
            return Err(E_INVALIDARG);
        }
        Ok(Self { id, role })
    }

    fn resolve(&self) -> Result<Arc<AudioEndpoint>, HRESULT> {
        let endpoints = refresh_capture();
        if let Some(id) = &self.id {
            return endpoints
                .into_iter()
                .find(|ep| ep.id.eq_ignore_ascii_case(id))
                .ok_or(MF_E_NOT_FOUND);
        }
        // The MMDevice layer exposes one default across all three roles.
        endpoints
            .into_iter()
            .next()
            .ok_or(MF_E_NO_CAPTURE_DEVICES_AVAILABLE)
    }

    unsafe fn activation(self, ep: &AudioEndpoint) -> Result<ComPtr, HRESULT> {
        let requested_role = self.role;
        let activation = create_activate_with_attrs_factory(Arc::new(move |_, iid, out| {
            let source = match self.resolve().and_then(|ep| source::create(ep)) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            com_call_qi(source.as_ptr(), iid, out)
        }));
        let obj = ComPtr::from_raw(activation).ok_or(E_OUTOFMEMORY)?;
        check_hr(com_call_slot(
            activation,
            24,
            &SOURCE_TYPE as *const _ as u64,
            &AUDIO as *const _ as u64,
            0,
        ))?;
        set_string(activation, &ENDPOINT_ID, &ep.id)?;
        set_string(activation, &FRIENDLY_NAME, &ep.friendly_name())?;
        let link = format!(
            r"\\?\SWD#MMDEVAPI#{}#{{2eef81be-33fa-4800-9670-1cd474972c3f}}",
            ep.id
        );
        set_string(activation, &AUDIO_LINK, &link)?;
        if let Some(value) = requested_role {
            check_hr(com_call_slot(
                activation,
                21,
                &ROLE as *const _ as u64,
                value as u64,
                0,
            ))?;
        }
        Ok(obj)
    }
}

unsafe fn enumerate(attrs: Object) -> Result<Vec<ComPtr>, HRESULT> {
    if source_type(attrs)? == VIDEO {
        return Ok(Vec::new());
    }
    let role = role(attrs)?;
    if role.is_some() {
        let selection = Selection { id: None, role };
        let endpoint = match selection.resolve() {
            Ok(v) => v,
            Err(MF_E_NO_CAPTURE_DEVICES_AVAILABLE) => return Ok(Vec::new()),
            Err(hr) => return Err(hr),
        };
        return Ok(vec![selection.activation(&endpoint)?]);
    }
    refresh_capture()
        .into_iter()
        .map(|ep| {
            Selection {
                id: Some(ep.id.clone()),
                role: None,
            }
            .activation(&ep)
        })
        .collect()
}

pub unsafe extern "win64" fn MFEnumDeviceSources(
    attrs: Object,
    out: *mut *mut Object,
    count: *mut u32,
) -> HRESULT {
    if attrs.is_null() || out.is_null() || count.is_null() {
        return E_INVALIDARG;
    }
    let items = match enumerate(attrs) {
        Ok(list) => list,
        Err(hr) => return hr,
    };
    let Ok(n) = u32::try_from(items.len()) else {
        return E_OUTOFMEMORY;
    };
    let mut array = null_mut();
    if n != 0 {
        array = CoTaskMemAlloc(items.len() * std::mem::size_of::<Object>()).cast::<Object>();
        if array.is_null() {
            return E_OUTOFMEMORY;
        }
        for (index, item) in items.into_iter().enumerate() {
            array.add(index).write_unaligned(item.into_raw());
        }
    }
    out.write_unaligned(array);
    count.write_unaligned(n);
    S_OK
}

pub unsafe extern "win64" fn MFCreateDeviceSource(attrs: Object, out: *mut Object) -> HRESULT {
    if attrs.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    match Selection::from_attrs(attrs)
        .and_then(|selection| selection.resolve())
        .and_then(|ep| source::create(ep))
    {
        Ok(source) => {
            out.write_unaligned(source.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}
pub unsafe extern "win64" fn MFCreateDeviceSourceActivate(
    attrs: Object,
    out: *mut Object,
) -> HRESULT {
    if attrs.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let selected = match Selection::from_attrs(attrs) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let ep = match selected.resolve() {
        Ok(ep) => ep,
        Err(hr) => return hr,
    };
    match selected.activation(&ep) {
        Ok(act) => {
            out.write_unaligned(act.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests;
