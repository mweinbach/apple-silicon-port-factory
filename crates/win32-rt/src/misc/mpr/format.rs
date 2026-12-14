//! Offline network display-name formatting for `mpr.dll`
//! (`WNetFormatNetworkNameA` / `WNetFormatNetworkNameW`).
//!
//! Contracts cross-referenced against:
//! - `third_party/wine-12/include/winnetwk.h` (`WNFMT_MULTILINE`,
//!   `WNFMT_ABBREVIATED`, `WNFMT_INENUM`, `WNFMT_CONNECTION`)
//! - `third_party/wine-12/include/npapi.h` (`PF_NPFormatNetworkName`) and
//!   Microsoft Learn `NPFormatNetworkName`
//! - `mingw-w64/lib32/mpr.def` (`WNetFormatNetworkNameA@24`,
//!   `WNetFormatNetworkNameW@24`) and Microsoft `winfile` 6-arg call contract
//!
//! Strictly offline synthetic string formatting for the local built-in LanMan
//! provider (`DEFAULT_PROVIDER_NAME`); no third-party network provider DLL
//! dispatch or real network access.

use super::*;
use crate::kernel32::memory::read_terminated_text;
use crate::misc::mswsock::storage::writable;

const WNFMT_MULTILINE: DWORD = 0x01;
const WNFMT_ABBREVIATED: DWORD = 0x02;
const WNFMT_INENUM: DWORD = 0x10;
const WNFMT_CONNECTION: DWORD = 0x20;
const WNFMT_VALID_MASK: DWORD =
    WNFMT_MULTILINE | WNFMT_ABBREVIATED | WNFMT_INENUM | WNFMT_CONNECTION;

fn abbreviate_ellipsis(text: &str, max_chars: usize) -> String {
    if max_chars < 4 || text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn format_remote_name(remote: &str, flags: DWORD, ave_char_per_line: DWORD) -> String {
    let multiline = (flags & WNFMT_MULTILINE) != 0;
    let abbreviated = (flags & WNFMT_ABBREVIATED) != 0;
    let limit = ave_char_per_line as usize;

    if abbreviated {
        if let Some(unc) = UncPath::parse(remote) {
            if let Some(share) = unc.share {
                let target = if unc.suffix.is_empty() {
                    share.to_owned()
                } else {
                    format!("{share}\\{}", unc.suffix)
                };
                let single = format!("{target} on '{}'", unc.server);
                if limit > 0 && single.chars().count() > limit {
                    if multiline {
                        return format!("{target}\non '{}'", unc.server);
                    }
                    if limit >= 4 {
                        return abbreviate_ellipsis(&single, limit);
                    }
                }
                return single;
            }
        }
        if limit >= 4 && remote.chars().count() > limit {
            return abbreviate_ellipsis(remote, limit);
        }
        return remote.to_owned();
    }

    if multiline && limit > 0 && remote.chars().count() > limit {
        if let Some(unc) = UncPath::parse(remote) {
            if let Some(share) = unc.share {
                return if unc.suffix.is_empty() {
                    format!("\\\\{}\n\\{share}", unc.server)
                } else {
                    format!("\\\\{}\n\\{share}\\{}", unc.server, unc.suffix)
                };
            }
        }
    }

    remote.to_owned()
}

pub unsafe extern "win64" fn WNetFormatNetworkNameW(
    lp_provider: LPCWSTR,
    lp_remote_name: LPCWSTR,
    lp_formatted_name: LPWSTR,
    lpn_length: *mut DWORD,
    dw_flags: DWORD,
    dw_ave_char_per_line: DWORD,
) -> DWORD {
    if (dw_flags & !WNFMT_VALID_MASK) != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if lp_provider.is_null()
        || lp_remote_name.is_null()
        || lpn_length.is_null()
        || writable(lpn_length, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(provider) = read_terminated_text(lp_provider as usize, true, DEFAULT_MAX_STR_LEN) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let Ok(remote) = read_terminated_text(lp_remote_name as usize, true, DEFAULT_MAX_STR_LEN)
    else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if !is_known_provider(&provider) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    let cap = std::ptr::read_unaligned(lpn_length);
    if lp_formatted_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let formatted = format_remote_name(&remote, dw_flags, dw_ave_char_per_line);
    let units: Vec<u16> = formatted.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = units.len() as DWORD;
    if lp_formatted_name.is_null() || cap < needed {
        std::ptr::write_unaligned(lpn_length, needed);
        return finish_wnet(WN_MORE_DATA);
    }
    if writable(lp_formatted_name, units.len()).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(lp_formatted_name.add(i), u);
    }
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetFormatNetworkNameA(
    lp_provider: LPCSTR,
    lp_remote_name: LPCSTR,
    lp_formatted_name: LPSTR,
    lpn_length: *mut DWORD,
    dw_flags: DWORD,
    dw_ave_char_per_line: DWORD,
) -> DWORD {
    if (dw_flags & !WNFMT_VALID_MASK) != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if lp_provider.is_null()
        || lp_remote_name.is_null()
        || lpn_length.is_null()
        || writable(lpn_length, 1).is_err()
    {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(provider) = read_terminated_text(lp_provider as usize, false, DEFAULT_MAX_STR_LEN)
    else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let Ok(remote) = read_terminated_text(lp_remote_name as usize, false, DEFAULT_MAX_STR_LEN)
    else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if !is_known_provider(&provider) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    let cap = std::ptr::read_unaligned(lpn_length);
    if lp_formatted_name.is_null() && cap > 0 {
        return finish_wnet(WN_BAD_POINTER);
    }
    let formatted = format_remote_name(&remote, dw_flags, dw_ave_char_per_line);
    let raw = formatted.as_bytes();
    let needed = (raw.len() + 1) as DWORD;
    if lp_formatted_name.is_null() || cap < needed {
        std::ptr::write_unaligned(lpn_length, needed);
        return finish_wnet(WN_MORE_DATA);
    }
    if writable(lp_formatted_name, raw.len() + 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    std::ptr::copy_nonoverlapping(raw.as_ptr(), lp_formatted_name, raw.len());
    std::ptr::write_unaligned(lp_formatted_name.add(raw.len()), 0u8);
    WN_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn format_network_name_wide_and_ansi_handle_flags_errors_and_unaligned_io() {
        unsafe {
            let prov_w = wide(DEFAULT_PROVIDER_NAME);
            let bad_prov_w = wide("Unknown Provider");
            let unc_w = wide(r"\\filesrv\docs");

            let mut len_raw = [0u8; 6];
            let len_ptr = len_raw.as_mut_ptr().add(1).cast::<DWORD>();
            len_ptr.write_unaligned(0);

            assert_eq!(
                WNetFormatNetworkNameW(
                    prov_w.as_ptr(),
                    unc_w.as_ptr(),
                    std::ptr::null_mut(),
                    len_ptr,
                    0x8000,
                    20,
                ),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetFormatNetworkNameW(
                    bad_prov_w.as_ptr(),
                    unc_w.as_ptr(),
                    std::ptr::null_mut(),
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    20,
                ),
                WN_BAD_PROVIDER
            );
            assert_eq!(
                WNetFormatNetworkNameW(
                    prov_w.as_ptr(),
                    unc_w.as_ptr(),
                    std::ptr::null_mut(),
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    40,
                ),
                WN_MORE_DATA
            );
            // "docs on 'filesrv'\0" -> 18 UTF-16 units
            assert_eq!(len_ptr.read_unaligned(), 18);

            let mut out_raw = [0x5au8; 80];
            let out_w = out_raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                WNetFormatNetworkNameW(
                    prov_w.as_ptr(),
                    unc_w.as_ptr(),
                    out_w,
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    40,
                ),
                WN_SUCCESS
            );
            assert_eq!(out_raw[0], 0x5a);
            assert_eq!(read_wide_z(out_w, DEFAULT_MAX_STR_LEN), "docs on 'filesrv'");

            // Multiline wrap when width is narrower than single-line abbreviated string.
            len_ptr.write_unaligned(32);
            assert_eq!(
                WNetFormatNetworkNameW(
                    prov_w.as_ptr(),
                    unc_w.as_ptr(),
                    out_w,
                    len_ptr,
                    WNFMT_ABBREVIATED | WNFMT_MULTILINE,
                    10,
                ),
                WN_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w, DEFAULT_MAX_STR_LEN),
                "docs\non 'filesrv'"
            );

            // ANSI path with ellipsis abbreviation.
            let prov_a = b"Microsoft Windows Network\0";
            let unc_a = b"\\\\filesrv\\docs\0";
            let mut out_a = [0u8; 32];
            len_ptr.write_unaligned(32);
            assert_eq!(
                WNetFormatNetworkNameA(
                    prov_a.as_ptr(),
                    unc_a.as_ptr(),
                    out_a.as_mut_ptr(),
                    len_ptr,
                    WNFMT_ABBREVIATED,
                    12,
                ),
                WN_SUCCESS
            );
            assert_eq!(
                CStr::from_ptr(out_a.as_ptr().cast()).to_str().unwrap(),
                "docs on '..."
            );

            // Null pointer rejection.
            assert_eq!(
                WNetFormatNetworkNameA(
                    std::ptr::null(),
                    unc_a.as_ptr(),
                    out_a.as_mut_ptr(),
                    len_ptr,
                    0,
                    0,
                ),
                WN_BAD_POINTER
            );

            assert!(crate::lookup("mpr.dll", "WNetFormatNetworkNameA").is_some());
            assert!(crate::lookup("mpr.dll", "WNetFormatNetworkNameW").is_some());
        }
    }
}
