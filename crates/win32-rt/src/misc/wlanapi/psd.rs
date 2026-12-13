//! Guest configuration and parsing of Wi-Fi Proximity Service Discovery IEs.
//! WlanSetPsdIEDataList documents the wire format and two hash test vectors.
//! WLAN_RAW_DATA_LIST in wlanapi.h defines offsets relative to each entry.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::bcrypt::Digest;

const MAX_ENTRIES: usize = 5;
const MAX_DATA_SIZE: usize = 240;
const PSD_OUI_AND_TYPE: [u8; 4] = [0x00, 0x50, 0xf2, 6];

unsafe fn format_hash(format: *const WCHAR) -> Option<[u8; 4]> {
    let base = format as usize;
    let max = crate::strings::DEFAULT_MAX_STR_LEN * 2;
    let readable = inaccessible(base, max, false).map_or(max, |end| end.saturating_sub(base));
    let mut len = 0;
    while len + 2 <= readable {
        if format.add(len / 2).read_unaligned() == 0 {
            // Both supported host architectures and the Win64 guest use UTF-16LE.
            let bytes = std::slice::from_raw_parts(format.cast::<u8>(), len);
            return Digest::Sha256.hmac(&[], bytes)[..4].try_into().ok();
        }
        len += 2;
    }
    None
}

fn matching_blobs(mut ies: &[u8], hash: [u8; 4]) -> Result<Vec<&[u8]>, DWORD> {
    let mut blobs = Vec::new();
    while !ies.is_empty() {
        let [tag, len, body @ ..] = ies else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        if body.len() < usize::from(*len) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (element, rest) = body.split_at(usize::from(*len));
        ies = rest;
        if *tag != 221 || !element.starts_with(&PSD_OUI_AND_TYPE) {
            continue;
        }
        if element.len() < 8 || element.len() - 8 > MAX_DATA_SIZE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if element[4..8] == hash {
            if blobs.len() == MAX_ENTRIES {
                return Err(ERROR_INVALID_PARAMETER);
            }
            blobs.push(&element[8..]);
        }
    }
    Ok(blobs)
}

pub(super) unsafe fn extract(
    handle: HANDLE,
    size: DWORD,
    data: *const u8,
    format: *const WCHAR,
    reserved: *const c_void,
    out: *mut *mut u8,
) -> DWORD {
    if out.is_null() || inaccessible(out as usize, std::mem::size_of::<*mut u8>(), true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(ptr::null_mut());
    if handle.is_null() || size == 0 || data.is_null() || format.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !wlan_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(handle as usize))
    {
        return ERROR_INVALID_HANDLE;
    }
    let Some(hash) = format_hash(format) else {
        return ERROR_INVALID_PARAMETER;
    };
    if inaccessible(data as usize, size as usize, false).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let blobs = match matching_blobs(std::slice::from_raw_parts(data, size as usize), hash) {
        Ok(blobs) => blobs,
        Err(status) => return status,
    };
    // The SDK limits the list to five 240-byte entries. Empty results have
    // the two fixed DWORDs and no directory entries or payloads.
    let mut position = 8 + 8 * blobs.len();
    let total = position + blobs.iter().map(|b| b.len()).sum::<usize>();
    let list = WlanAllocateMemory(total as DWORD).cast::<u8>();
    if list.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    list.cast::<u32>().write_unaligned(total as u32);
    list.add(4)
        .cast::<u32>()
        .write_unaligned(blobs.len() as u32);
    for (index, blob) in blobs.into_iter().enumerate() {
        let offset = 8 + index * 8;
        let entry = list.add(offset).cast::<u32>();
        entry.write_unaligned((position - offset) as u32);
        entry.add(1).write_unaligned(blob.len() as u32);
        ptr::copy_nonoverlapping(blob.as_ptr(), list.add(position), blob.len());
        position += blob.len();
    }
    out.write_unaligned(list);
    ERROR_SUCCESS
}

unsafe fn encode(list: *const u8, hash: [u8; 4]) -> Result<Vec<u8>, DWORD> {
    use crate::misc::mswsock::storage::{read, readable};
    let [size, count] = read(list.cast::<[u32; 2]>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let count = count as usize;
    let table = 8 + count * 8;
    if count > MAX_ENTRIES || table > size as usize || readable(list, size).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut encoded = Vec::new();
    for i in 0..count {
        let pos = 8 + i * 8;
        let [offset, len] = list.add(pos).cast::<[u32; 2]>().read_unaligned();
        let start = pos + offset as usize;
        let len = len as usize;
        if start < table || start + len > size as usize || len > MAX_DATA_SIZE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        encoded.extend_from_slice(&[221, (8 + len) as u8]);
        encoded.extend_from_slice(&PSD_OUI_AND_TYPE);
        encoded.extend_from_slice(&hash);
        encoded.extend_from_slice(std::slice::from_raw_parts(list.add(start), len));
    }
    Ok(encoded)
}

// Registration is tied to the WLAN client lifetime. No hardware is
// exposed in this guest, so configuration does not emit a beacon.
pub unsafe extern "win64" fn WlanSetPsdIEDataList(
    handle: HANDLE,
    format: *const WCHAR,
    list: *const u8,
    reserved: *mut c_void,
) -> DWORD {
    if let Err(code) = config::validate(handle, reserved) {
        return code;
    }
    let Ok(uri) = crate::misc::mswsock::storage::string(format.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if uri.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(hash) = format_hash(format) else {
        return ERROR_INVALID_PARAMETER;
    };
    let encoded = match encode(list, hash) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    let mut clients = wlan_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(client) = clients.get_mut(&(handle as usize)) else {
        return ERROR_INVALID_HANDLE;
    };
    if encoded.is_empty() {
        client.psd.remove(&uri);
    } else {
        client.psd.insert(uri, encoded);
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    const DISCOVERY: &str = "http://schemas.xmlsoaps.org/ws/2004/10/discovery";
    const HASH: [u8; 4] = [0xf8, 0xcb, 0x35, 0x15];

    #[test]
    fn psd_registration_uses_entry_relative_offsets_and_dies_with_client() {
        unsafe {
            let mut handle = ptr::null_mut();
            assert_eq!(WlanOpenHandle(2, ptr::null_mut(), &mut 0, &mut handle), 0);
            let format = crate::strings::to_wide_z(DISCOVERY);
            let mut list = [28u32, 2, 16, 2, 10, 2, 0x0403_0201];
            assert_eq!(
                WlanSetPsdIEDataList(
                    handle,
                    format.as_ptr(),
                    list.as_ptr().cast(),
                    ptr::null_mut()
                ),
                0
            );
            list[4] = 1000;
            assert_eq!(
                WlanSetPsdIEDataList(
                    handle,
                    format.as_ptr(),
                    list.as_ptr().cast(),
                    ptr::null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            let ies = wlan_table().lock().unwrap()[&(handle as usize)].psd[DISCOVERY].clone();
            assert_eq!(
                matching_blobs(&ies, HASH).unwrap(),
                [&[1u8, 2][..], &[3u8, 4][..]]
            );
            assert_eq!(WlanCloseHandle(handle, ptr::null_mut()), 0);
            assert!(!wlan_table()
                .lock()
                .unwrap()
                .contains_key(&(handle as usize)));
        }
    }

    #[test]
    fn psd_extract_matches_microsoft_vectors_and_uses_per_entry_offsets() {
        unsafe {
            assert!(crate::lookup("wlanapi.dll", "WlanExtractPsdIEDataList").is_some());
            let mut uri = vec![0xfa];
            uri.extend(
                DISCOVERY
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes),
            );
            let format = uri.as_ptr().add(1).cast::<u16>();
            assert_eq!(format_hash(format), Some(HASH));
            let other = crate::strings::to_wide_z(
                "http://schemas.microsoft.com/networking/discoveryformat/v2",
            );
            assert_eq!(format_hash(other.as_ptr()), Some([0xcf, 0xf1, 0x64, 0x17]));

            let mut handle = ptr::null_mut();
            let mut version = 0;
            assert_eq!(
                WlanOpenHandle(2, ptr::null_mut(), &mut version, &mut handle),
                ERROR_SUCCESS
            );
            let ies = [
                0, 1, b'X', 221, 11, 0, 0x50, 0xf2, 6, 0xf8, 0xcb, 0x35, 0x15, 1, 2, 3, 221, 9, 0,
                0x50, 0xf2, 6, 0xcf, 0xf1, 0x64, 0x17, 0xfe, 221, 10, 0, 0x50, 0xf2, 6, 0xf8, 0xcb,
                0x35, 0x15, 4, 5,
            ];
            let mut slot = [0xbbu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let get = |bytes: &[u8]| {
                WlanExtractPsdIEDataList(
                    handle,
                    bytes.len() as u32,
                    bytes.as_ptr(),
                    format,
                    ptr::null(),
                    out,
                )
            };
            assert_eq!(get(&ies), ERROR_SUCCESS);
            let list = out.read_unaligned();
            assert_eq!(
                list.cast::<[u32; 6]>().read_unaligned(),
                [29, 2, 16, 3, 11, 2]
            );
            assert_eq!(
                list.add(24).cast::<[u8; 5]>().read_unaligned(),
                [1, 2, 3, 4, 5]
            );
            assert_eq!((slot[0], slot[9]), (0xbb, 0xbb));
            WlanFreeMemory(list.cast());
            assert_eq!(get(&ies[..3]), ERROR_SUCCESS);
            let empty = out.read_unaligned();
            assert_eq!(empty.cast::<[u32; 2]>().read_unaligned(), [8, 0]);
            WlanFreeMemory(empty.cast());
            assert_eq!(get(&ies[..ies.len() - 1]), ERROR_INVALID_PARAMETER);
            assert!(out.read_unaligned().is_null());
            assert_eq!(get(&ies[3..16].repeat(6)), ERROR_INVALID_PARAMETER);
            assert_eq!(WlanCloseHandle(handle, ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(get(&ies), ERROR_INVALID_HANDLE);
            assert!(out.read_unaligned().is_null());
        }
    }
}
