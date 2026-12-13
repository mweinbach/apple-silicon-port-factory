//! MS-SRVS 3.1.4.34 NetprNameCanonicalize. The local name worker drops
//! the server parameter (MinGW netutils.def @20 and netapi32.def @24).
//! Match the byte length convention of NetpwPathCanonicalize at the public
//! Win32 boundary. Neither name worker contacts another machine.

use super::*;
use crate::misc::mswsock::storage::{string, writable};

pub(super) fn limit(kind: DWORD, legacy: bool) -> Result<usize, DWORD> {
    Ok(match kind {
        1 | 3 => {
            if legacy {
                20
            } else {
                256
            }
        }
        4 => {
            if legacy {
                15
            } else {
                259
            }
        }
        5 => 16,
        6 | 13 => 15,
        7 => {
            if legacy {
                15
            } else {
                80
            }
        }
        8 | 10 | 11 => 259,
        9 => {
            if legacy {
                12
            } else {
                80
            }
        }
        2 | 12 => return Err(ERROR_NOT_SUPPORTED),
        _ => return Err(ERROR_INVALID_PARAMETER),
    })
}

pub unsafe extern "win64" fn NetpwNameCanonicalize(
    name: LPCWSTR,
    out: LPWSTR,
    bytes: DWORD,
    kind: DWORD,
    flags: DWORD,
) -> DWORD {
    if flags & !(NAME_LM2 | 1) != 0
        || bytes > 64_000
        || name.is_null()
        || (out.is_null() && bytes != 0)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let legacy = flags & NAME_LM2 != 0;
    let maximum = match limit(kind, legacy) {
        Ok(limit) => limit,
        Err(e) => return e,
    };
    // Read fully before writing so the operation can run in place.
    let Ok(source) = string(name.cast(), true) else {
        return ERROR_INVALID_NAME;
    };
    let wide = crate::strings::to_wide_z(&source);
    let mut units = match checked_name(wide.as_ptr(), kind) {
        Ok(units) => units,
        Err(e) => return e,
    };
    units.truncate(maximum);
    let required = if flags & 1 != 0 { maximum } else { units.len() };
    if bytes as usize / 2 <= required {
        return NERR_BUF_TOO_SMALL;
    }
    if writable(out, units.len() + 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let upper = legacy || matches!(kind, 5 | 8 | 10 | 11);
    for (index, unit) in units.into_iter().chain([0]).enumerate() {
        out.add(index).write_unaligned(if upper {
            crate::strings::wupper(unit)
        } else {
            unit
        });
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_NetNameCanonicalize(
    servername: LPCWSTR,
    name: LPCWSTR,
    out: LPWSTR,
    bytes: DWORD,
    kind: DWORD,
    flags: DWORD,
) -> DWORD {
    if let Err(e) = local_request(servername) {
        return e;
    }
    NetpwNameCanonicalize(name, out, bytes, kind, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn canonical_name_truncates_lm2_share_and_checks_actual_and_maximum_lengths() {
        unsafe {
            let mut memory = [0xa5u8; 30];
            let out = memory.as_mut_ptr().add(1).cast::<u16>();
            let text = to_wide_z("abCdefghijklmore");
            let local = to_wide_z(r"\\localhost");
            let remote = to_wide_z(r"\\remote.invalid");
            assert_eq!(
                I_NetNameCanonicalize(remote.as_ptr(), text.as_ptr(), out, 26, 9, NAME_LM2),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetpwNameCanonicalize(text.as_ptr(), out, 25, 9, NAME_LM2),
                NERR_BUF_TOO_SMALL
            );
            assert_eq!(
                NetpwNameCanonicalize(text.as_ptr(), out, 26, 9, 2),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(memory, [0xa5u8; 30]);
            assert_eq!(
                I_NetNameCanonicalize(local.as_ptr(), text.as_ptr(), out, 26, 9, NAME_LM2),
                0
            );
            assert_eq!(read_wide_z(out, 13), "ABCDEFGHIJKL");
            assert_eq!((memory[0], memory[27]), (0xa5, 0xa5));
            let event = to_wide_z("myEvent");
            assert_eq!(
                NetpwNameCanonicalize(event.as_ptr(), out, 16, 5, 1),
                NERR_BUF_TOO_SMALL
            );
            assert_eq!(NetpwNameCanonicalize(event.as_ptr(), out, 16, 5, 0), 0);
            assert_eq!(read_wide_z(out, 8), "MYEVENT");
            assert_eq!(NetpwNameCanonicalize(out, out, 16, 3, 0), 0);
            assert_eq!(read_wide_z(out, 8), "MYEVENT");
        }
    }
}
