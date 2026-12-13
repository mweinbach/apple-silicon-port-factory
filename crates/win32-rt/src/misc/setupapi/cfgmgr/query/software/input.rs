//! Win64 SW_DEVICE_CREATE_INFO (swdevicedef.h) and DEVPROPERTY inputs.
//! Capture caller-owned strings and data before publishing any node or link.
use super::*;
use crate::kernel32::memory::read_terminated_bytes;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Info {
    pub(super) size: u32,
    pub(super) id: usize,
    pub(super) hardware: usize,
    pub(super) compatible: usize,
    pub(super) container: usize,
    pub(super) capabilities: u32,
    pub(super) description: usize,
    pub(super) location: usize,
    pub(super) security: usize,
}
const _: () = assert!(size_of::<Info>() == 72);

pub(super) struct Request {
    pub(super) id: String,
    pub(super) description: Option<String>,
    pub(super) software: local::Software,
    pub(super) properties: Vec<Update>,
}

pub(super) struct Update {
    pub(super) key: Key,
    pub(super) ty: u32,
    pub(super) data: Vec<u8>,
}

pub(super) unsafe fn properties(n: u32, array: *const u8) -> Fallible<Vec<Update>> {
    check_pair(n, array, size_of::<Property>())?;
    let mut bytes_left = MAX_RESULT_BYTES;
    let mut updates = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for i in 0..n as usize {
        let p = array
            .add(i * size_of::<Property>())
            .cast::<Property>()
            .read_unaligned();
        let key = p.key.validate()?.key();
        let len = p.size as usize;
        if p.key.store != 0
            || key.1 < 2
            || key.0 == [0; 16]
            || !seen.insert(key)
            || len > 65534
            || !accessible(p.data, len, false)
        {
            return Err(E_INVALIDARG);
        }
        bytes_left = bytes_left.checked_sub(len).ok_or(E_OUTOFMEMORY)?;
        let data = if len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(p.data as *const u8, len).to_vec()
        };
        if !registry::properties::valid_value(p.ty, &data) {
            return Err(E_INVALIDARG);
        }
        updates.push(Update {
            key,
            ty: p.ty,
            data,
        });
    }
    Ok(updates)
}

fn optional(ptr: usize) -> Fallible<Option<String>> {
    if ptr == 0 {
        return Ok(None);
    }
    u16::input(ptr as LPCWSTR).map(Some).ok_or(E_INVALIDARG)
}

fn list(mut address: usize) -> Fallible<Vec<String>> {
    let mut list = Vec::new();
    if address == 0 {
        return Ok(list);
    }
    let mut remaining = 32767usize;
    loop {
        let bytes =
            read_terminated_bytes::<2>(address, remaining.min(200)).map_err(|_| E_INVALIDARG)?;
        if bytes.is_empty() {
            return Ok(list);
        }
        let id = String::from_utf16(
            &bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .map_err(|_| E_INVALIDARG)?;
        if id.contains([',', '/']) || !id.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(E_INVALIDARG);
        }
        remaining = remaining
            .checked_sub(bytes.len() / 2 + 1)
            .ok_or(E_INVALIDARG)?;
        address = address.checked_add(bytes.len() + 2).ok_or(E_INVALIDARG)?;
        list.push(id);
    }
}

pub(super) unsafe fn capture(
    bus: LPCWSTR,
    parent: LPCWSTR,
    info: *const u8,
    n: u32,
    props: *const u8,
) -> Fallible<Request> {
    if !accessible(info as usize, 4, false)
        || info.cast::<u32>().read_unaligned() as usize != size_of::<Info>()
        || !accessible(info as usize, size_of::<Info>(), false)
    {
        return Err(E_INVALIDARG);
    }
    let input = info.cast::<Info>().read_unaligned();
    let bus = u16::input(bus).ok_or(E_INVALIDARG)?;
    let parent = u16::input(parent).ok_or(E_INVALIDARG)?;
    let instance = u16::input(input.id as LPCWSTR).ok_or(E_INVALIDARG)?;
    if !local::component(&instance)
        || !local::component(&bus)
        || parent.is_empty()
        || input.capabilities & !15 != 0
    {
        return Err(E_INVALIDARG);
    }
    let id = format!(r"SWD\{bus}\{instance}").to_ascii_uppercase();
    if id.len() >= 200 {
        return Err(E_INVALIDARG);
    }
    let hardware = list(input.hardware)?;
    let mut compatible = list(input.compatible)?;
    if input.capabilities & 8 != 0 && hardware.is_empty() && compatible.is_empty() {
        return Err(E_INVALIDARG);
    }
    let container = if input.container == 0 {
        None
    } else {
        if !accessible(input.container, 16, false) {
            return Err(E_INVALIDARG);
        }
        Some(read_guid(input.container as *const u8).ok_or(E_INVALIDARG)?)
    };
    let description = optional(input.description)?;
    let location = optional(input.location)?;
    let properties = properties(n, props)?;
    // No hardware re-parenting, driver loads or installation of security
    // descriptors by the metadata-only software-device enumerator.
    if !parent.eq_ignore_ascii_case(ROOT_ID) || input.security != 0 || input.capabilities & 8 != 0 {
        return Err(NOT_SUPPORTED);
    }
    for fallback in [r"SWD\GenericRaw", r"SWD\Generic"] {
        if !compatible
            .iter()
            .any(|id| id.eq_ignore_ascii_case(fallback))
        {
            compatible.push(fallback.to_string());
        }
    }
    Ok(Request {
        id,
        description,
        properties,
        software: local::Software {
            hardware,
            compatible,
            container,
            location,
            capabilities: input.capabilities,
        },
    })
}
