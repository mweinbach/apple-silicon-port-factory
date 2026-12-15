//! Win10 18362 tdh 8320/6e20/49c0, Win11 26100 9a50/9f78/22e58.
//! Numeric WBEM ValueMap + Values pairs from the same local ROOT\WMI
//! class definitions that IWbemServices exposes to guest clients.
use super::*;
use crate::heap;
use crate::kernel32::guest::{self, OutputBatch, RecordInput};

const WBEM_VALUEMAP: u32 = 8;

unsafe fn lookup(name: *const u16, length: Option<usize>) -> Result<Vec<u8>, u32> {
    if length.is_some_and(|n| n < 3) {
        return Err(ERROR_NOT_FOUND);
    }
    let raw = RecordInput::wide_bytes(name, 1024)?;
    let units: Vec<_> = raw
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .collect();
    let full = String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let (class, property) = full.split_once('.').ok_or(ERROR_NOT_FOUND)?;
    if length.is_some() {
        let dot = (name as usize)
            .checked_add(2 * class.encode_utf16().count())
            .ok_or(ERROR_NOACCESS)?;
        if !guest::writable(dot as *mut u16, 2) {
            return Err(ERROR_NOACCESS);
        }
    }
    let entries = crate::misc::wbemprox::numeric_map(class, property).ok_or(ERROR_NOT_FOUND)?;
    // 9fbb: the provider looks up the NUL-terminated name first. Only
    // serialize a hit if the caller's length agrees with the actual name.
    if length.is_some_and(|n| n != units.len()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut bytes = vec![0; 16 + 8 * entries.len()];
    let offset = push_wide_z(&mut bytes, &full);
    bytes[..4].copy_from_slice(&offset.to_le_bytes());
    bytes[4..8].copy_from_slice(&WBEM_VALUEMAP.to_le_bytes());
    bytes[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    for (i, (value, label)) in entries.into_iter().enumerate() {
        let offset = push_wide_z(&mut bytes, label);
        let start = 16 + 8 * i;
        bytes[start..start + 4].copy_from_slice(&offset.to_le_bytes());
        bytes[start + 4..start + 8].copy_from_slice(&value.to_le_bytes());
    }
    Ok(bytes)
}

pub unsafe extern "win64" fn TdhpGetEventMapInfoWBEM(
    name: LPWSTR,
    length: usize,
    out: *mut *mut c_void,
    size: *mut u32,
) -> u32 {
    let bytes = match lookup(name, Some(length)) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let Some(outputs) = OutputBatch::capture([(size as usize, 4), (out as usize, 8)]) else {
        return ERROR_NOACCESS;
    };
    let p = heap::alloc_in(heap::process_heap(), bytes.len(), true);
    if p.is_null() {
        return if outputs.publish_field(1, &[0; 8]) {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            ERROR_NOACCESS
        };
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
    if !outputs.publish([
        &(bytes.len() as u32).to_le_bytes(),
        &(p as usize).to_le_bytes(),
    ]) {
        heap::free_in(heap::process_heap(), 0, p);
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

pub(super) unsafe fn copy_map(
    event: *const EVENT_RECORD,
    name: LPWSTR,
    buffer: *mut c_void,
    size: *mut u32,
) -> u32 {
    let Some(length) = OutputBatch::capture([(size as usize, 4)]) else {
        return ERROR_NOACCESS;
    };
    let Some(cap) = length.read_count(0) else {
        return ERROR_NOACCESS;
    };
    let cap = cap as usize;
    if (cap == 0) != buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(header) = guest::read::<6>(event.cast()) else {
        return ERROR_NOACCESS;
    };
    if header[5] & 1 == 0 {
        return ERROR_NOT_FOUND;
    }
    let bytes = match lookup(name, None) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let needed = (bytes.len() as u32).to_le_bytes();
    if cap < bytes.len() {
        return if length.publish([&needed]) {
            ERROR_INSUFFICIENT_BUFFER
        } else {
            ERROR_NOACCESS
        };
    }
    let Some(outputs) = OutputBatch::capture_after(
        Some(length),
        [(size as usize, 4), (buffer as usize, bytes.len())],
    ) else {
        return ERROR_NOACCESS;
    };
    if outputs.publish([&needed, &bytes]) {
        ERROR_SUCCESS
    } else {
        ERROR_NOACCESS
    }
}

// TdhFormatProperty 26100 40f30 / 40c68. A caller can supply a copied
// map, so re-read its fields, never rely on the address returned earlier.
unsafe fn numeric_label(map: *const u8, value: u32) -> Result<Vec<u8>, u32> {
    let input = RecordInput::new(map as usize, 16).ok_or(ERROR_NOACCESS)?;
    let extent = heap::size(map.cast_mut().cast()).unwrap_or(usize::MAX);
    let copy = |off: usize, target: &mut [u8]| {
        let end = off.checked_add(target.len()).ok_or(ERROR_NOACCESS)?;
        if end > extent || (map as usize).checked_add(end).is_none() {
            return Err(ERROR_NOACCESS);
        }
        input
            .copy(map.wrapping_add(off), target)
            .then_some(())
            .ok_or(ERROR_NOACCESS)
    };
    let mut hdr = [0; 16];
    copy(0, &mut hdr)?;
    if hdr[4..8] != WBEM_VALUEMAP.to_le_bytes() || hdr[12..] != [0; 4] {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let count = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as usize;
    if count > 4096 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut array = vec![0; count * 8];
    copy(16, &mut array)?;
    let row = array
        .chunks_exact(8)
        .find(|r| r[4..] == value.to_le_bytes())
        .ok_or(ERROR_EVT_INVALID_EVENT_DATA)?;
    let offset = u32::from_le_bytes(row[..4].try_into().unwrap()) as usize;
    if offset < 16 + array.len() || offset > 1024 * 1024 || offset & 1 != 0 {
        return Err(ERROR_EVT_INVALID_EVENT_DATA);
    }
    let mut label = Vec::new();
    for i in 0..1024 {
        let mut unit = [0; 2];
        copy(offset + 2 * i, &mut unit)?;
        label.extend_from_slice(&unit);
        if unit == [0, 0] {
            return Ok(label);
        }
    }
    Err(ERROR_EVT_INVALID_EVENT_DATA)
}

pub(super) unsafe fn format(
    map: *const c_void,
    ty: u16,
    len: u16,
    data: *const u8,
) -> Result<(Vec<u8>, u16), u32> {
    let width = match ty {
        TDH_INTYPE_UINT8 => 1u16,
        TDH_INTYPE_UINT16 => 2,
        TDH_INTYPE_UINT32 | TDH_INTYPE_HEXINT32 => 4,
        _ => return Err(ERROR_NOT_SUPPORTED),
    };
    if len < width {
        return Err(111); // ERROR_BUFFER_OVERFLOW
    }
    let input = RecordInput::new(data as usize, width as usize).ok_or(ERROR_NOACCESS)?;
    let mut raw = [0; 4];
    if !input.copy(data, &mut raw[..width as usize]) {
        return Err(ERROR_NOACCESS);
    }
    let label = numeric_label(map.cast(), u32::from_le_bytes(raw))?;
    Ok((label, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_class_map_format_copied_numeric_entry_and_free_original() {
        unsafe {
            let mut name = crate::strings::to_wide_z("RegisteredGuids.GuidType");
            let mut map = std::ptr::null_mut();
            let mut n = 0;
            assert_eq!(
                TdhpGetEventMapInfoWBEM(name.as_mut_ptr(), name.len() - 1, &mut map, &mut n),
                0
            );
            let copy = std::slice::from_raw_parts(map.cast::<u8>(), n as usize).to_vec();
            assert!(crate::heap::free(map));
            let mut buffer = [0u16; 64];
            let mut size = 0;
            let mut consumed = 99;
            let info = TRACE_EVENT_INFO_HEADER::default();
            let format = |value: u8, size: &mut u32, dst: LPWSTR, consumed: &mut u16| {
                TdhFormatProperty(
                    std::ptr::addr_of!(info).cast(),
                    copy.as_ptr().cast(),
                    8,
                    TDH_INTYPE_UINT8,
                    TDH_OUTTYPE_NULL,
                    1,
                    1,
                    &value,
                    size,
                    dst,
                    consumed,
                )
            };
            assert_eq!(
                format(2, &mut size, std::ptr::null_mut(), &mut consumed),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!((size, consumed), (20, 99));
            assert_eq!(format(2, &mut size, buffer.as_mut_ptr(), &mut consumed), 0);
            assert_eq!(consumed, 1);
            assert_eq!(&buffer[..10], crate::strings::to_wide_z("Data Guid"));
            assert_eq!(
                format(4, &mut size, buffer.as_mut_ptr(), &mut consumed),
                ERROR_EVT_INVALID_EVENT_DATA
            );
        }
    }
}
