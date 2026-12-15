//! Win10 18362.329 tdh 7b70, 55e0 and 5144. One caller-provided
//! EventTrace provider/category/event with no payload properties.
mod query;
use super::push_wide_z;
use crate::heap;
use crate::kernel32::guest::{self, OutputBatch};
use crate::types::err::*;
use std::ffi::c_void;

struct Event {
    provider: [u8; 16],
    provider_name: String,
    task: Option<String>,
    opcode: u8,
    opcode_name: Option<String>,
}

impl Event {
    fn encode(&self, guid: [u8; 16], version: u8) -> Result<Vec<u8>, u32> {
        // Even a zero-property record includes the inline first
        // EVENT_PROPERTY_INFO. Offsets are relative to TRACE_EVENT_INFO.
        let mut bytes = vec![0; 0x88];
        if self.provider == [0; 16] {
            bytes[..16].copy_from_slice(&guid);
        } else {
            bytes[..16].copy_from_slice(&self.provider);
            bytes[16..32].copy_from_slice(&guid);
        }
        bytes[0x22] = version;
        bytes[0x25] = self.opcode;
        bytes[0x30] = 1; // DecodingSourceWbem
        for (at, text) in [
            (0x34, Some(self.provider_name.as_str())),
            (0x44, self.task.as_deref()),
            (0x48, self.opcode_name.as_deref()),
        ] {
            let Some(text) = text else { continue };
            if text.contains('\0') || text.encode_utf16().count() >= 1024 {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let off = push_wide_z(&mut bytes, text);
            bytes[at..at + 4].copy_from_slice(&off.to_le_bytes());
        }
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        Ok(bytes)
    }
}

pub unsafe extern "win64" fn TdhpFindMatchClassFromWBEM(
    service: *mut c_void,
    _pointer_size: u32, // Only property decoding consumes this argument.
    event: *const u8,
    version: u8,
    count: *mut u32,
    list: *mut *mut *mut u8,
    size: *mut u32,
) -> u32 {
    if count.is_null() || size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // Capture before any COM calls, but only require list/size to be
    // writable if we actually found an event. A miss writes count alone.
    let outputs =
        OutputBatch::capture([(size as usize, 4), (list as usize, 8), (count as usize, 4)]);
    let cleared = match &outputs {
        Some(batch) => batch.publish_field(2, &[0; 4]),
        None => guest::WatchedDword::capture(count).is_some_and(|field| field.write(0)),
    };
    if !cleared {
        return ERROR_NOACCESS;
    }
    // 26100 23a9a: format the GUID before resolving the default service.
    let Ok(guid) = guest::read::<16>(event) else {
        return ERROR_NOACCESS;
    };
    if service.is_null() {
        return 0x1070;
    }
    let data = match query::query(service, guid, version).and_then(|e| e.encode(guid, version)) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let Some(outputs) = outputs else {
        return ERROR_NOACCESS;
    };
    let total = data.len() + 8;
    let block = heap::alloc_in(heap::process_heap(), total, true).cast::<u8>();
    if block.is_null() {
        return if outputs.publish([&(total as u32).to_le_bytes(), &[0; 8], &1u32.to_le_bytes()]) {
            ERROR_NOT_ENOUGH_MEMORY
        } else {
            ERROR_NOACCESS
        };
    }
    block.cast::<*mut u8>().write_unaligned(block.add(8));
    std::ptr::copy_nonoverlapping(data.as_ptr(), block.add(8), data.len());
    if !outputs.publish([
        &(total as u32).to_le_bytes(),
        &(block as usize).to_le_bytes(),
        &1u32.to_le_bytes(),
    ]) {
        heap::free_in(heap::process_heap(), 0, block.cast());
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_event_precedes_missing_service_after_count_clear() {
        let mut count = 7;
        let mut size = 12;
        let mut list = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                TdhpFindMatchClassFromWBEM(
                    std::ptr::null_mut(), 8, std::ptr::null(), 0, &mut count, &mut list, &mut size,
                ),
                ERROR_NOACCESS
            );
        }
        assert_eq!((count, size), (0, 12));
    }

    #[test]
    fn empty_property_array_and_packed_string_offsets() {
        let mut event = Event {
            provider: [1; 16],
            provider_name: "Prov".into(),
            task: Some("Task".into()),
            opcode: 254,
            opcode_name: Some("Op".into()),
        };
        let bytes = event.encode([2; 16], 255).unwrap();
        assert_eq!(bytes.len(), 0xa8);
        assert_eq!(&bytes[16..32], &[2; 16]);
        assert_eq!((bytes[0x22], bytes[0x25]), (255, 254));
        assert_eq!((bytes[0x34], bytes[0x44], bytes[0x48]), (0x88, 0x92, 0x9c));
        assert_eq!(&bytes[0x64..0x88], &[0; 36]);
        assert_eq!(&bytes[0xa2..], &[0; 6]);
        event.provider = [0; 16];
        event.task = None;
        event.opcode_name = Some(String::new());
        let bytes = event.encode([2; 16], 0).unwrap();
        assert_eq!(&bytes[..16], &[2; 16]);
        assert_eq!(&bytes[16..32], &[0; 16]);
        assert_eq!(&bytes[0x44..0x4c], &[0; 8]);
    }
}
