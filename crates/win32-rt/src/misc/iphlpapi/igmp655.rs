//! Server 2003 AMD64 iphlpapi 3790.2706 RVA 12d90; tcpip 3790.5440
//! VA 66af0. IOCTL 120054 uses a four-byte reply for the sizing query.
use super::{try_enumerate_host_interfaces, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER};
use crate::kernel32::guest::OutputBatch;

pub unsafe extern "win64" fn GetIgmpList(address: u32, buf: *mut u32, size: *mut u32) -> u32 {
    let Some(length) = OutputBatch::capture([(size as usize, 4)]) else {
        return ERROR_INVALID_PARAMETER;
    };
    let (length, output) = if buf.is_null() {
        (length, None)
    } else {
        let Some(capacity) = length.read_count(0).filter(|n| *n > 4) else {
            return ERROR_INVALID_PARAMETER;
        };
        let Some(pair) = OutputBatch::capture_after(
            Some(length),
            [(size as usize, 4), (buf as usize, capacity as usize)],
        ) else {
            return ERROR_INVALID_PARAMETER;
        };
        let [length, data] = pair.into_parts();
        (length, Some((data, capacity as usize / 4)))
    };
    let address = address.to_ne_bytes();
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    if address == [0; 4] || !interfaces.iter().any(|i| {
        i.is_up() && i.ipv4.iter().any(|v| v.addr == address)
    }) {
        if output.is_some() {
            length.publish([&[0; 4]]);
        }
        return ERROR_INVALID_PARAMETER;
    }
    let groups = crate::misc::ws2_32::guest_igmp_groups(address);
    publish(length, output, &groups)
}

unsafe fn publish(
    length: OutputBatch<1>,
    output: Option<(OutputBatch<1>, usize)>,
    groups: &[[u8; 4]],
) -> u32 {
    let Some((data, capacity)) = output else {
        let Some(bytes) = u32::try_from(groups.len()).ok().and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(8)) else {
            return crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
        };
        return if length.publish([&bytes.to_le_bytes()]) {
            ERROR_INSUFFICIENT_BUFFER
        } else {
            ERROR_INVALID_PARAMETER
        };
    };
    let count = groups.len().min(capacity);
    let bytes = groups[..count].as_flattened();
    let Some(pair) = data.subrange(0, bytes.len())
        .and_then(|data| OutputBatch::join([length, data])) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !pair.publish([&(bytes.len() as u32).to_le_bytes(), bytes]) {
        return ERROR_INVALID_PARAMETER;
    }
    if count < groups.len() { ERROR_INSUFFICIENT_BUFFER } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_returns_whole_addresses_and_the_written_byte_count() {
        let mut bytes = [0xaau8; 10];
        let mut size = 9u32;
        let length = OutputBatch::capture([(&mut size as *mut _ as usize, 4)]).unwrap();
        let data = OutputBatch::capture([(bytes.as_mut_ptr() as usize, 9)]).unwrap();
        let groups = [[239, 1, 0, 32], [224, 0, 0, 1], [239, 2, 0, 2]];
        unsafe {
            assert_eq!(publish(length, Some((data, 2)), &groups), ERROR_INSUFFICIENT_BUFFER);
        }
        assert_eq!(size, 8);
        assert_eq!(bytes, [239, 1, 0, 32, 224, 0, 0, 1, 0xaa, 0xaa]);
    }
}
