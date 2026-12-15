//! AMD64 TBS 26100.712: a cached WindowsAIKHash bypasses the WNF wait
//! (299a -> 2cca). Only the default guest registry location is supported.
use crate::{
    advapi32::machine_value_transaction,
    kernel32::guest::OutputBatch,
    types::{err, BOOL, E_INVALIDARG, E_NOTIMPL, HRESULT, S_OK},
};

const KEY: &str = r"System\CurrentControlSet\Services\TPM\WMI";
const SHORT: HRESULT = 0x8007_007au32 as i32;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const MAX_HASH_BYTES: usize = 4096;

// The guest may supply public metadata, but the runtime cannot claim a
// TPM-backed identity. Support only the unprotected branch at 2d38..2db0,
// while propagating RegGetValueW wrong-type/size errors on optional values.
fn read_digest(backing_cap: Option<usize>) -> Result<Vec<u8>, HRESULT> {
    let fields = [
        (KEY, "WindowsAIKHash", None),
        (KEY, "WindowsAIKPub", None),
        (KEY, "TpmBackedDeviceID", None),
    ];
    machine_value_transaction(
        &fields[..if backing_cap.is_some() { 3 } else { 1 }],
        |values| {
            let hash = match values[0] {
                None => return Err(err::ERROR_NOT_SUPPORTED),
                Some((REG_BINARY, hash)) => hash,
                Some(_) => return Err(ERROR_UNSUPPORTED_TYPE),
            };
            if hash.is_empty() || hash.len() > MAX_HASH_BYTES {
                return Err(err::ERROR_INVALID_DATA);
            }
            if backing_cap.is_some_and(|cap| cap >= hash.len()) {
                match values[1] {
                    None => {}
                    Some((REG_BINARY, _)) => return Err(err::ERROR_NOT_SUPPORTED),
                    Some(_) => return Err(ERROR_UNSUPPORTED_TYPE),
                }
                match values[2] {
                    None => {}
                    Some((REG_DWORD, data)) if data.len() > 4 => return Err(err::ERROR_MORE_DATA),
                    Some((REG_DWORD, data)) if data.iter().all(|&b| b == 0) => {}
                    Some((REG_DWORD, _)) => return Err(err::ERROR_NOT_SUPPORTED),
                    Some(_) => return Err(ERROR_UNSUPPORTED_TYPE),
                }
            }
            Ok(hash.to_vec())
        },
    )
    .map_err(|code| match code {
        err::ERROR_NOT_SUPPORTED => E_NOTIMPL,
        _ => (0x8007_0000 | (code & 0xffff)) as HRESULT,
    })
}

// Publish disjoint optional outputs together, including unaligned counts.
unsafe fn publish(fields: &[(usize, &[u8])], status: HRESULT) -> HRESULT {
    unsafe fn write<const N: usize>(fields: [(usize, &[u8]); N]) -> bool {
        OutputBatch::capture(fields.map(|(addr, data)| (addr, data.len())))
            .is_some_and(|batch| batch.publish(fields.map(|(_, data)| data)))
    }
    let parts: Vec<_> = fields.iter().copied().filter(|f| f.0 != 0).collect();
    let ok = match parts.as_slice() {
        [] => true,
        [a] => write([*a]),
        [a, b] => write([*a, *b]),
        [a, b, c] => write([*a, *b, *c]),
        _ => false,
    };
    if ok {
        status
    } else {
        E_INVALIDARG
    }
}

// GetDeviceID at 3660 moves R9 to stack slot five and clears R9D.
pub unsafe extern "win64" fn GetDeviceIDWithTimeout(
    buf: *mut u8,
    size: u32,
    used: *mut u32,
    _timeout: u32,
    protected: *mut BOOL,
) -> HRESULT {
    if used.is_null() {
        return E_INVALIDARG;
    }
    let backing_cap = (!buf.is_null() && !protected.is_null()).then_some(size as usize);
    let hash = match read_digest(backing_cap) {
        Ok(hash) => hash,
        Err(hr) => return hr,
    };
    let fits = !buf.is_null() && size as usize >= hash.len();
    let count = (hash.len() as u32).to_le_bytes();
    if !fits {
        return publish(
            &[(used as usize, &count)],
            if buf.is_null() { S_OK } else { SHORT },
        );
    }
    publish(
        &[
            (used as usize, &count),
            (buf as usize, &hash),
            (protected as usize, &[0; 4]),
        ],
        S_OK,
    )
}

// GetDeviceIDString at 2570: standard padded Base64, count includes NUL.
pub(super) unsafe fn string(
    buf: *mut u16,
    count: u32,
    used: *mut u32,
    protected: *mut BOOL,
) -> HRESULT {
    let hash = match read_digest((!protected.is_null()).then_some(usize::MAX)) {
        Ok(hash) => hash,
        // 259c..25b4 clears all present outputs before looking up the hash.
        // Stage the final values so invalid or overlapping fields cannot
        // leave the caller with only part of the result.
        Err(hr) => {
            return publish(
                &[
                    (used as usize, &[0; 4]),
                    (buf as usize, &[0; 2]),
                    (protected as usize, &[0; 4]),
                ],
                hr,
            )
        }
    };
    let text_units = hash.len().div_ceil(3) * 4 + 1;
    if buf.is_null() && count as usize >= text_units {
        return E_INVALIDARG;
    }
    let mut bytes = Vec::new();
    let status = if count as usize >= text_units {
        bytes.reserve_exact(text_units * 2);
        for byte in crate::net_tls::base64_encode(&hash).bytes() {
            bytes.extend_from_slice(&[byte, 0]);
        }
        bytes.extend_from_slice(&[0, 0]);
        S_OK
    } else {
        // Retail clears the first WCHAR on a non-null buffer even on a short read,
        // and returns S_OK for NULL-buffer or zero-count sizing (268a..26ab).
        if !buf.is_null() {
            bytes.extend_from_slice(&[0, 0]);
        }
        if buf.is_null() || count == 0 {
            S_OK
        } else {
            SHORT
        }
    };
    publish(
        &[
            (used as usize, &(text_units as u32).to_le_bytes()),
            (buf as usize, &bytes),
            (protected as usize, &[0; 4]),
        ],
        status,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HR_INVALID_DATA: HRESULT = (0x8007_0000 | err::ERROR_INVALID_DATA) as HRESULT;
    const HR_MORE_DATA: HRESULT = (0x8007_0000 | err::ERROR_MORE_DATA) as HRESULT;
    const HR_UNSUPPORTED_TYPE: HRESULT = (0x8007_0000 | ERROR_UNSUPPORTED_TYPE) as HRESULT;

    #[test]
    fn cached_public_digest_is_live_and_never_asserts_hardware_backing() {
        unsafe {
            let hash = [0x55u8; 32];
            let name = crate::strings::to_wide_z("WindowsAIKHash");
            let pub_name = crate::strings::to_wide_z("WindowsAIKPub");
            let flag = crate::strings::to_wide_z("TpmBackedDeviceID");
            let mut key = std::ptr::null_mut();
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    0x8000_0002usize as _,
                    crate::strings::to_wide_z(KEY).as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0x2001f,
                    std::ptr::null_mut(),
                    &mut key,
                    std::ptr::null_mut()
                ),
                0
            );
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_BINARY,
                    hash.as_ptr(),
                    32
                ),
                0
            );

            let mut buf = [0u8; 65];
            let mut n = 0u32;
            let mut backed = 9;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 200, &mut backed),
                S_OK
            );
            assert_eq!((&buf[..32], n, backed), (&hash[..], 32, 0));

            // NULL-buffer short sizing on cached string succeeds for count < text_units
            // and rejects count >= text_units without writing outputs.
            n = 7;
            backed = 9;
            assert_eq!(string(std::ptr::null_mut(), 1, &mut n, &mut backed), S_OK);
            assert_eq!((n, backed), (45, 0));
            n = 7;
            backed = 9;
            assert_eq!(string(std::ptr::null_mut(), 44, &mut n, &mut backed), S_OK);
            assert_eq!((n, backed), (45, 0));
            n = 7;
            backed = 9;
            assert_eq!(
                string(std::ptr::null_mut(), 45, &mut n, &mut backed),
                E_INVALIDARG
            );
            assert_eq!((n, backed), (7, 9));

            // Bounded variable REG_BINARY lengths (1, 31, 65, 4096) succeed; 0 and 4097 fail.
            for (len, expected_units) in
                [(1usize, 5u32), (31, 45), (65, 89), (MAX_HASH_BYTES, 5465)]
            {
                let payload = vec![0x5au8; len];
                assert_eq!(
                    crate::advapi32::RegSetValueExW(
                        key,
                        name.as_ptr(),
                        0,
                        REG_BINARY,
                        payload.as_ptr(),
                        len as u32,
                    ),
                    0
                );
                let mut out = vec![0u8; len];
                n = 0;
                backed = 3;
                assert_eq!(
                    GetDeviceIDWithTimeout(out.as_mut_ptr(), len as u32, &mut n, 0, &mut backed),
                    S_OK
                );
                assert_eq!(
                    (out.as_slice(), n, backed),
                    (payload.as_slice(), len as u32, 0)
                );
                let mut wide = vec![0u16; expected_units as usize];
                n = 0;
                backed = 3;
                assert_eq!(
                    string(wide.as_mut_ptr(), expected_units, &mut n, &mut backed),
                    S_OK
                );
                assert_eq!((n, backed, *wide.last().unwrap()), (expected_units, 0, 0));
            }
            for bad_len in [0usize, MAX_HASH_BYTES + 1] {
                let payload = vec![0x5au8; bad_len];
                assert_eq!(
                    crate::advapi32::RegSetValueExW(
                        key,
                        name.as_ptr(),
                        0,
                        REG_BINARY,
                        payload.as_ptr(),
                        bad_len as u32,
                    ),
                    0
                );
                n = 99;
                backed = 5;
                assert_eq!(
                    GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                    HR_INVALID_DATA
                );
                assert_eq!((n, backed), (99, 5));
            }

            // Restore 32-byte digest and verify optional property types & backing refusal.
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_BINARY,
                    hash.as_ptr(),
                    32
                ),
                0
            );
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    pub_name.as_ptr(),
                    0,
                    REG_DWORD,
                    [0, 0, 0, 0].as_ptr(),
                    4,
                ),
                0
            );
            n = 99;
            backed = 5;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                HR_UNSUPPORTED_TYPE
            );
            assert_eq!((n, backed), (99, 5));
            assert_eq!(
                string(std::ptr::null_mut(), 1, &mut n, &mut backed),
                HR_UNSUPPORTED_TYPE
            );
            assert_eq!((n, backed), (0, 0));
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(n, 32);

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    pub_name.as_ptr(),
                    0,
                    REG_BINARY,
                    [1, 2, 3, 4].as_ptr(),
                    4,
                ),
                0
            );
            n = 99;
            backed = 5;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                E_NOTIMPL
            );
            assert_eq!((n, backed), (99, 5));
            assert_eq!(crate::advapi32::RegDeleteValueW(key, pub_name.as_ptr()), 0);

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    flag.as_ptr(),
                    0,
                    REG_BINARY,
                    [0, 0, 0, 0].as_ptr(),
                    4,
                ),
                0
            );
            n = 99;
            backed = 5;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                HR_UNSUPPORTED_TYPE
            );
            assert_eq!((n, backed), (99, 5));

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    flag.as_ptr(),
                    0,
                    REG_DWORD,
                    [0u8; 8].as_ptr(),
                    8,
                ),
                0
            );
            n = 99;
            backed = 5;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                HR_MORE_DATA
            );
            assert_eq!((n, backed), (99, 5));

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    flag.as_ptr(),
                    0,
                    REG_DWORD,
                    [0, 0, 0, 0].as_ptr(),
                    4,
                ),
                0
            );
            backed = 5;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                S_OK
            );
            assert_eq!((n, backed), (32, 0));

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    flag.as_ptr(),
                    0,
                    REG_DWORD,
                    [1, 0, 0, 0].as_ptr(),
                    4,
                ),
                0
            );
            n = 99;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                E_NOTIMPL
            );
            assert_eq!((n, backed), (99, 0));
            assert_eq!(crate::advapi32::RegDeleteValueW(key, flag.as_ptr()), 0);

            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_DWORD,
                    [0, 0, 0, 0].as_ptr(),
                    4,
                ),
                0
            );
            n = 99;
            assert_eq!(
                GetDeviceIDWithTimeout(buf.as_mut_ptr(), 32, &mut n, 0, &mut backed),
                HR_UNSUPPORTED_TYPE
            );
            assert_eq!(n, 99);

            assert_eq!(crate::advapi32::RegDeleteValueW(key, name.as_ptr()), 0);
            assert_eq!(crate::advapi32::RegCloseKey(key), 0);
        }
    }
}
