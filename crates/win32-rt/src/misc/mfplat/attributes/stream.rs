//! MFSerializeAttributesToStream and MFDeserializeAttributesFromStream.
//! The documented API specifies IStream round trips and reference handling
//! but does not publish the Windows wire layout. Use our existing MF blob
//! layout for values. A by-reference item holds a presence bit, followed
//! (after the value data) by a stream reference or a COM marshal packet.
//! Never persist an interface address. This is a runtime-local encoding.
//!
//! Contracts: Windows SDK mfobjects.h / mfidl.h (IMFObjectReferenceStream),
//! Wine 12.0-rc2 include/mfobjects.idl. The blob encoder/decoder reused below
//! is attributed alongside AttributeBlob in the parent module.
use super::super::E_UNEXPECTED;
use super::*;
use crate::misc::combase::{CoMarshalInterface, CoUnmarshalInterface};
use std::ptr::null_mut;

const BYREF: u32 = 1;
const REFERENCE_STREAM: Guid = crate::com::guid("09ef5be3-c8a7-469e-8b70-73bf25bb193f");
const STG_E_READFAULT: HRESULT = 0x8003001eu32 as HRESULT;
const STG_E_WRITEFAULT: HRESULT = 0x8003001du32 as HRESULT;
const MAX_VALUES: usize = 128 * 1024 * 1024;
const HEADER: usize = STORE_HEADER_SIZE as usize;
const ITEM: usize = STORE_ITEM_SIZE as usize;
type Object = *mut c_void;

fn check(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn temporary_store() -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut();
    check(create_attributes(&mut ptr, 0))?;
    ComPtr::from_raw(ptr).ok_or(E_OUTOFMEMORY)
}

unsafe fn validate(store: Object, options: u32, stream: Object) -> Result<(), HRESULT> {
    if [store, stream].into_iter().any(|p| {
        p.is_null() || crate::kernel32::memory::inaccessible(p as usize, 8, false).is_some()
    }) {
        return Err(E_POINTER);
    }
    if options & !BYREF != 0 {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

unsafe fn transfer(stream: Object, slot: usize, mut bytes: &mut [u8]) -> Result<(), HRESULT> {
    let error = if slot == 3 {
        STG_E_READFAULT
    } else {
        STG_E_WRITEFAULT
    };
    while !bytes.is_empty() {
        let mut done = 0u32;
        let hr = com_call_slot(
            stream,
            slot,
            bytes.as_mut_ptr() as u64,
            bytes.len() as u64,
            (&mut done as *mut u32) as u64,
        );
        check(hr)?;
        if done == 0 || done as usize > bytes.len() {
            return Err(error);
        }
        bytes = &mut bytes[done as usize..];
        if hr == S_FALSE && !bytes.is_empty() {
            return Err(error);
        }
    }
    Ok(())
}

unsafe fn reference_interface(stream: Object) -> Result<Option<ComPtr>, HRESULT> {
    let mut out = null_mut();
    let hr = com_call_qi(stream, &REFERENCE_STREAM, &mut out);
    if hr == E_NOINTERFACE {
        return Ok(None);
    }
    check(hr)?;
    Ok(Some(ComPtr::from_raw(out).ok_or(E_UNEXPECTED)?))
}

unsafe fn save_object(
    stream: Object,
    interface: Option<&ComPtr>,
    object: Object,
) -> Result<(), HRESULT> {
    let hr = if let Some(iface) = interface {
        com_call_slot(
            iface.as_ptr(),
            3,
            (&IID_IUnknown as *const Guid) as u64,
            object as u64,
            0,
        )
    } else {
        // The runtime COM packet is valid in this process only.
        CoMarshalInterface(stream, &IID_IUnknown, object, 3, null_mut(), 0)
    };
    check(hr)
}

unsafe fn load_object(stream: Object, interface: Option<&ComPtr>) -> Result<ComPtr, HRESULT> {
    let mut object = null_mut();
    let hr = if let Some(iface) = interface {
        com_call_slot(
            iface.as_ptr(),
            4,
            (&IID_IUnknown as *const Guid) as u64,
            (&mut object as *mut Object) as u64,
            0,
        )
    } else {
        CoUnmarshalInterface(stream, &IID_IUnknown, &mut object)
    };
    check(hr)?;
    ComPtr::from_raw(object).ok_or(E_UNEXPECTED)
}

fn resize(bytes: &mut Vec<u8>, size: usize) -> Result<(), HRESULT> {
    if size > MAX_VALUES {
        return Err(E_OUTOFMEMORY);
    }
    bytes
        .try_reserve_exact(size.saturating_sub(bytes.len()))
        .map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(size, 0);
    Ok(())
}

pub(in crate::misc::mfplat) unsafe fn serialize(
    store: Object,
    options: u32,
    stream: Object,
) -> Result<(), HRESULT> {
    validate(store, options, stream)?;
    // CopyAllItems also handles foreign IMFAttributes implementations.
    // Finish the snapshot before entering arbitrary IStream/COM callbacks.
    let temp = temporary_store()?;
    check(com_call_slot(store, 32, temp.as_usize() as u64, 0, 0))?;
    let attrs = &(*temp.as_ptr().cast::<AttrHeader>()).attrs;
    let mut snapshot = attrs
        .lock
        .with_lock(|| std::mem::take(&mut *attrs.items.lock().unwrap()));
    if options & BYREF == 0 {
        snapshot.retain(|(_, v)| {
            !matches!(
                v,
                StoredValue::Object(_) | StoredValue::Value(AttrValue::Unknown(_))
            )
        });
    }
    let count = u32::try_from(snapshot.len()).map_err(|_| E_OUTOFMEMORY)?;
    let mut blob = AttributeBlob::new(count)?;
    let mut references = Vec::new();
    for (i, (key, value)) in snapshot.into_iter().enumerate() {
        if blob.size as usize > MAX_VALUES {
            return Err(E_OUTOFMEMORY);
        }
        match value {
            StoredValue::Object(object) => {
                references.push((i, Some(object)));
                blob.push(key, AttrValue::Uint64(1))?;
            }
            StoredValue::Value(AttrValue::Unknown(_)) => {
                references.push((i, None));
                blob.push(key, AttrValue::Uint64(0))?;
            }
            StoredValue::Value(value) => blob.push(key, value)?,
        }
    }
    let mut bytes = Vec::new();
    resize(&mut bytes, blob.size as usize)?;
    check(blob.write(bytes.as_mut_ptr(), blob.size))?;
    for (i, _) in &references {
        let start = HEADER + i * ITEM + 16;
        bytes[start..start + 8].copy_from_slice(&(MF_ATTRIBUTE_IUNKNOWN as u64).to_le_bytes());
    }
    let reference = if references.iter().any(|(_, obj)| obj.is_some()) {
        reference_interface(stream)?
    } else {
        None
    };
    transfer(stream, 4, &mut bytes)?;
    for (_, object) in references {
        if let Some(object) = object {
            save_object(stream, reference.as_ref(), object.as_ptr())?;
        }
    }
    Ok(())
}

pub(in crate::misc::mfplat) unsafe fn deserialize(
    store: Object,
    options: u32,
    stream: Object,
) -> Result<(), HRESULT> {
    validate(store, options, stream)?;
    let mut bytes = vec![0; HEADER];
    transfer(stream, 3, &mut bytes)?;
    if bytes[..4] != STORE_MAGIC.to_le_bytes() {
        return Err(E_UNEXPECTED);
    }
    let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let table_end = HEADER + count * ITEM;
    resize(&mut bytes, table_end)?;
    transfer(stream, 3, &mut bytes[HEADER..])?;

    // Determine this frame's extent without seeking or consuming a following
    // frame. Reuse the blob decoder for bounds, UTF-16 and scalar validation.
    let mut end = table_end;
    let mut references = Vec::new();
    for (i, item) in bytes[HEADER..].chunks_exact_mut(ITEM).enumerate() {
        let kind = u64::from_le_bytes(item[16..24].try_into().unwrap());
        let kind = u32::try_from(kind).map_err(|_| E_UNEXPECTED)?;
        match kind {
            MF_ATTRIBUTE_GUID | MF_ATTRIBUTE_STRING | MF_ATTRIBUTE_BLOB => {
                let len = u32::from_le_bytes(item[24..28].try_into().unwrap()) as usize;
                let offset = u32::from_le_bytes(item[28..32].try_into().unwrap()) as usize;
                if offset < table_end {
                    return Err(E_UNEXPECTED);
                }
                end = end.max(offset + len);
            }
            MF_ATTRIBUTE_IUNKNOWN => {
                if options & BYREF == 0 {
                    return Err(E_INVALIDARG);
                }
                let present = u64::from_le_bytes(item[24..32].try_into().unwrap());
                if present > 1 {
                    return Err(E_UNEXPECTED);
                }
                references.push((i, present != 0));
                item[16..24].copy_from_slice(&(MF_ATTRIBUTE_UINT64 as u64).to_le_bytes());
            }
            MF_ATTRIBUTE_UINT32 | MF_ATTRIBUTE_UINT64 | MF_ATTRIBUTE_DOUBLE => {}
            _ => return Err(E_UNEXPECTED),
        }
    }
    resize(&mut bytes, end)?;
    transfer(stream, 3, &mut bytes[table_end..])?;
    let values = decode_blob(bytes.as_ptr(), end as u32, true)?;
    if values.len() != count {
        return Err(E_UNEXPECTED);
    }
    let temp = temporary_store()?;
    let attrs = &(*temp.as_ptr().cast::<AttrHeader>()).attrs;
    attrs.replace_all(values);
    let reference = if references.iter().any(|(_, present)| *present) {
        reference_interface(stream)?
    } else {
        None
    };
    for (index, present) in references {
        let object = if present {
            Some(load_object(stream, reference.as_ref())?)
        } else {
            None
        };
        let next = StoredValue::take(AttrValue::Unknown(
            object.map_or(0, |o| o.into_raw() as usize),
        ));
        attrs.items.lock().unwrap()[index].1 = next;
    }
    // The temporary store releases every loaded object if a later item fails.
    // CopyAllItems replaces the destination only after the whole frame loads.
    check(attr_copy_all_items(temp.as_usize(), store))
}

#[cfg(test)]
mod tests;
