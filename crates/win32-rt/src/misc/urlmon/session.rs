// Adapted from Wine 12.0-rc2 dlls/urlmon/session.c.
// Copyright 2005-2006 Jacek Caban for CodeWeavers.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

const UAS_EXACTLEGACY: u32 = 0x1000;
const URL_ENCODING_DISABLE_UTF8: u32 = 0x2000_0000;

fn read_url_encoding(key: &str) -> u32 {
    // A user value of zero explicitly enables UTF-8, even when the machine
    // value disables it. Only absent or unreadable records try the next root.
    let disabled = [zones::HKCU, zones::HKLM]
        .into_iter()
        .find_map(|root| zones::dword(root, key, "UrlEncoding").ok().flatten())
        .unwrap_or(0);
    if disabled == 0 {
        URL_ENCODING_ENABLE_UTF8
    } else {
        URL_ENCODING_DISABLE_UTF8
    }
}

pub(super) fn url_encoding() -> u32 {
    read_url_encoding(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
}

// Legacy IE includes the names registered by applications under the
// guest Post Platform key. No host browser or system information is read.
fn append_post_platform(ua: &mut String) {
    const KEY_QUERY_VALUE: u32 = 1;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    let path = strings::to_wide_z(
        r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\5.0\User Agent\Post Platform",
    );
    let mut key = null_mut();
    unsafe {
        if crate::advapi32::RegOpenKeyExW(HKLM, path.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return;
        }
        let mut buffer = [0u16; 1024];
        let mut remaining = buffer.len().saturating_sub(ua.encode_utf16().count() + 2);
        for index in 0.. {
            let mut length = remaining.saturating_sub(2) as u32;
            if length == 0
                || crate::advapi32::RegEnumValueW(
                    key,
                    index,
                    buffer.as_mut_ptr(),
                    &mut length,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) != 0
            {
                break;
            }
            ua.push_str("; ");
            ua.push_str(&String::from_utf16_lossy(&buffer[..length as usize]));
            remaining -= 2 + length as usize;
        }
        crate::advapi32::RegCloseKey(key);
    }
}

fn custom() -> Option<String> {
    CUSTOM_USER_AGENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(super) fn build_user_agent(option: u32) -> String {
    let exact = option & UAS_EXACTLEGACY != 0;
    let requested = option & !UAS_EXACTLEGACY;
    let quirks = exact && requested == 7;
    if requested < 7 || (exact && !quirks) {
        if let Some(ua) = custom() {
            return ua;
        }
    }
    // URLMON's default display value is shared by modes 0 through 7.
    // Explicit modes and custom session values follow obtain_user_agent.
    let version = if exact { 7 } else { requested.clamp(7, 11) };
    let mut ua = format!("Mozilla/{}.0 (", if version < 9 { 4 } else { 5 });
    if version < 11 {
        ua.push_str(&format!("compatible; MSIE {version}.0; "));
    }
    ua.push_str(&format!(
        "Windows NT {}.{}; Win64; x64",
        crate::teb::OS_MAJOR,
        crate::teb::OS_MINOR
    ));
    if !quirks {
        ua.push_str("; Trident/7.0");
    }
    if version < 9 {
        append_post_platform(&mut ua);
    }
    ua.push_str(if version == 11 {
        "; rv:11.0) like Gecko"
    } else {
        ")"
    });
    ua
}

// Keep the pre-existing WinINet download identity independent of the
// URLMON compatibility string reported by ObtainUserAgentString(0).
pub(super) fn download_user_agent() -> String {
    custom().unwrap_or_else(|| build_user_agent(11))
}

// URLMON #445. Only the leading DWORD of the undocumented emulation
// structure is used by Wine. A custom session string takes precedence
// over that field, even if the argument is null.
pub(super) unsafe extern "win64" fn map_browser_emulation_mode_to_user_agent(
    mode: *const c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let ua = if let Some(value) = custom() {
        value
    } else {
        if mode.is_null() {
            return E_INVALIDARG;
        }
        let version = match read_unaligned(mode.cast::<u32>()) {
            5 => 7,
            v @ 7..=11 => v,
            _ => return E_FAIL,
        };
        build_user_agent(version)
    };
    match copy_task_string(strings::to_wide_z(&ua).as_ptr()) {
        Ok(p) => {
            write_unaligned(out, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn url_encoding_checks_user_then_machine_and_unaligned_output() {
        let key = r"Software\UrlmonEncodingUnitTest";
        let wide = strings::to_wide_z(key);
        let field = strings::to_wide_z("UrlEncoding");
        unsafe {
            assert_eq!(read_url_encoding(key), URL_ENCODING_ENABLE_UTF8);
            for (root, value, expected) in [
                (zones::HKLM, 1u32, URL_ENCODING_DISABLE_UTF8),
                (zones::HKCU, 0, URL_ENCODING_ENABLE_UTF8),
                (zones::HKCU, 2, URL_ENCODING_DISABLE_UTF8),
            ] {
                assert_eq!(
                    crate::advapi32::RegSetKeyValueW(
                        root,
                        wide.as_ptr(),
                        field.as_ptr(),
                        4,
                        std::ptr::addr_of!(value).cast(),
                        4
                    ),
                    0
                );
                assert_eq!(read_url_encoding(key), expected);
            }
            for root in [zones::HKCU, zones::HKLM] {
                assert_eq!(
                    crate::advapi32::RegDeleteKeyValueW(root, wide.as_ptr(), field.as_ptr()),
                    0
                );
                assert_eq!(crate::advapi32::RegDeleteKeyW(root, wide.as_ptr()), 0);
            }
            let mut bytes = [0xa5u8; 11];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let len = bytes.as_mut_ptr().add(6).cast::<u32>();
            assert_eq!(
                UrlMkGetSessionOption(URLMON_OPTION_URL_ENCODING, out.cast(), 3, len, 0),
                E_INVALIDARG
            );
            assert_eq!(bytes, [0xa5; 11]);
            assert_eq!(
                UrlMkGetSessionOption(URLMON_OPTION_URL_ENCODING, out.cast(), 4, len, 0),
                S_OK
            );
            assert_eq!(read_unaligned(out), url_encoding());
            assert_eq!(read_unaligned(len), 4);
            assert_eq!([bytes[0], bytes[5], bytes[10]], [0xa5; 3]);
        }
    }

    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            *CUSTOM_USER_AGENT.lock().unwrap_or_else(|e| e.into_inner()) = self.0.take();
        }
    }

    #[test]
    fn ordinal_445_maps_versions_and_respects_custom_agent() {
        let _restore = Restore(
            CUSTOM_USER_AGENT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
        unsafe {
            let mut buf = [0x11u8; 16];
            let mode = buf.as_mut_ptr().add(1).cast::<u32>();
            let out = buf.as_mut_ptr().add(6).cast::<LPWSTR>();
            for ver in 0..=12 {
                write_unaligned(mode, ver);
                let hr = map_browser_emulation_mode_to_user_agent(mode.cast(), out);
                let text = read_unaligned(out);
                if ver == 5 || (7..=11).contains(&ver) {
                    assert_eq!(hr, S_OK);
                    let value = strings::from_wide(text);
                    assert_eq!(value, build_user_agent(ver));
                    if ver < 11 {
                        assert!(value.contains(&format!("MSIE {}.0", ver.max(7))));
                    } else {
                        assert!(value.ends_with("rv:11.0) like Gecko"));
                    }
                    CoTaskMemFree(text.cast());
                } else {
                    assert_eq!(hr, E_FAIL);
                    assert!(text.is_null());
                }
            }
            assert!(!build_user_agent(UAS_EXACTLEGACY | 7).contains("Trident"));
            let default = build_user_agent(0);
            assert!(default.starts_with("Mozilla/4.0 (compatible; MSIE 7.0; "));
            for version in 1..=7 {
                assert_eq!(build_user_agent(version), default);
            }
            assert_eq!(build_user_agent(UAS_EXACTLEGACY | 11), default);
            assert_eq!(download_user_agent(), build_user_agent(11));
            assert_ne!(download_user_agent(), default);
            let mut bytes = [0x5au8; 6];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            let needed = (default.len() + 1) as u32;
            let mut agent_buf = vec![0x5a; needed as usize + 1];
            write_unaligned(count, needed - 1);
            assert_eq!(
                ObtainUserAgentString(0, agent_buf.as_mut_ptr(), count),
                E_OUTOFMEMORY
            );
            assert!(agent_buf.iter().all(|b| *b == 0x5a));
            assert_eq!(read_unaligned(count), needed);
            assert_eq!(
                ObtainUserAgentString(0, agent_buf.as_mut_ptr(), count),
                S_OK
            );
            assert_eq!(strings::from_ansi(agent_buf.as_ptr()), default);
            assert_eq!(
                (bytes[0], bytes[5], agent_buf[needed as usize]),
                (0x5a, 0x5a, 0x5a)
            );
            let mut agent = "App/3.2 \u{2603}\0ignored".as_bytes().to_vec();
            assert_eq!(
                UrlMkSetSessionOption(
                    URLMON_OPTION_USERAGENT,
                    agent.as_mut_ptr().cast(),
                    agent.len() as u32,
                    0
                ),
                S_OK
            );
            assert_eq!(
                UrlMkSetSessionOption(
                    URLMON_OPTION_USERAGENT,
                    agent.as_mut_ptr().cast(),
                    u32::MAX,
                    0
                ),
                S_OK
            );
            assert_eq!(
                map_browser_emulation_mode_to_user_agent(std::ptr::null(), out),
                S_OK
            );
            let text = read_unaligned(out);
            assert_eq!(download_user_agent(), build_user_agent(0));
            assert_eq!(download_user_agent(), "App/3.2 \u{2603}");
            assert_eq!(strings::from_wide(text), "App/3.2 \u{2603}");
            CoTaskMemFree(text.cast());
            assert_eq!((buf[0], buf[5], buf[14]), (0x11, 0x11, 0x11));
            assert_eq!(
                map_browser_emulation_mode_to_user_agent(mode.cast(), null_mut()),
                E_POINTER
            );
        }
    }
}
