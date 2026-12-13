// Adapted from Wine 12.0-rc2 dlls/winhttp/session.c, Copyright 2008
// Hans Leidekker for CodeWeavers. LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//
// Only the process-local guest registry is consulted. A configured proxy
// can be read and written even though the transport remains direct-only.
// Never substitute an unproxied connection for a configured named proxy.

use super::*;
use crate::advapi32::{RegGetValueW, RegSetKeyValueW};
use crate::kernel32::memory::{GlobalAlloc, GlobalFree};
use std::ptr::{null_mut, read_unaligned, write_unaligned};

pub(super) mod settings;
mod discovery;
pub(super) use discovery::discover_wide;
pub(in crate::misc) use discovery::{discover_proxy, refresh_wininet_settings};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const CONNECTIONS: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Connections";
const WINHTTP_SETTINGS: &str = "WinHttpSettings";
const WININET_SETTINGS: &str = "DefaultConnectionSettings";
const WINHTTP_SETTINGS_MAGIC: u32 = 0x18;
const WININET_SETTINGS_MAGIC: u32 = 0x46;
const PROXY_TYPE_DIRECT: u32 = 1;
const PROXY_TYPE_PROXY: u32 = 2;
const PROXY_USE_PAC_SCRIPT: u32 = 4;
const PROXY_AUTODETECT_SETTINGS: u32 = 8;
const WINHTTP_ACCESS_TYPE_NAMED_PROXY: u32 = 3;
const REG_BINARY: u32 = 3;
const RRF_RT_REG_BINARY: u32 = 0x08;
pub(super) const ERROR_WINHTTP_AUTO_PROXY_SERVICE_ERROR: u32 = 12178;

// WINHTTP_AUTOPROXY_RUN_INPROCESS and RUN_OUTPROCESS_ONLY. The active
// provider offers in-process static settings. It cannot honor a required
// service boundary, even when a static fallback was also requested.
pub(super) fn check_execution_mode(flags: u32) -> Result<(),u32> {
    match flags & 0x30000 {
        0x30000 => Err(ERROR_INVALID_PARAMETER),
        0x20000 => Err(ERROR_WINHTTP_AUTO_PROXY_SERVICE_ERROR),
        _ => Ok(()),
    }
}

const _: () = assert!(std::mem::size_of::<WINHTTP_PROXY_INFO>() == 24);
const _: () = assert!(std::mem::size_of::<WINHTTP_CURRENT_USER_IE_PROXY_CONFIG>() == 32);
const _: () = assert!(std::mem::size_of::<WINHTTP_AUTOPROXY_OPTIONS>() == 32);

fn load(root: HANDLE, name: &str) -> Result<Option<Vec<u8>>, u32> {
    let key = strings::to_wide_z(CONNECTIONS);
    let value = strings::to_wide_z(name);
    let read = |buf, len: &mut u32| unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            buf,
            len,
        )
    };
    let mut size = 0;
    match read(null_mut(), &mut size) {
        err::ERROR_FILE_NOT_FOUND => return Ok(None),
        err::ERROR_SUCCESS => {}
        error => return Err(error),
    }
    // Three counted strings and the connection header. Reject invalid
    // records instead of interpreting a truncated proxy as a direct route.
    if size as usize > 3 * DEFAULT_MAX_STR_LEN + 24 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut bytes = vec![0u8; size as usize];
    let status = read(bytes.as_mut_ptr().cast(), &mut size);
    if status != err::ERROR_SUCCESS {
        return Err(status);
    }
    bytes.truncate(size as usize);
    Ok(Some(bytes))
}

fn store(root: HANDLE, name: &str, bytes: &[u8]) -> Result<(), u32> {
    let len = u32::try_from(bytes.len()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let status = unsafe {
        RegSetKeyValueW(
            root,
            strings::to_wide_z(CONNECTIONS).as_ptr(),
            strings::to_wide_z(name).as_ptr(),
            REG_BINARY,
            bytes.as_ptr().cast(),
            len,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

fn take_dword(data: &mut &[u8]) -> Result<u32, u32> {
    let (word, rest) = data
        .split_first_chunk::<4>()
        .ok_or(err::ERROR_INVALID_DATA)?;
    *data = rest;
    Ok(u32::from_le_bytes(*word))
}

fn take_text<'a>(data: &mut &'a [u8]) -> Result<&'a [u8], u32> {
    let size = take_dword(data)? as usize;
    let (value, rest) = data.split_at_checked(size).ok_or(err::ERROR_INVALID_DATA)?;
    if value.contains(&0) || value.len() > DEFAULT_MAX_STR_LEN {
        return Err(err::ERROR_INVALID_DATA);
    }
    *data = rest;
    Ok(value)
}

#[derive(Default)]
struct Settings<'a> {
    proxy: Option<&'a [u8]>,
    bypass: Option<&'a [u8]>,
    script: Option<&'a [u8]>,
    auto_detect: bool,
}

fn decode<'a>(bytes: Option<&'a [u8]>, wininet: bool) -> Result<Settings<'a>, u32> {
    let Some(mut data) = bytes else {
        return Ok(Settings::default());
    };
    let magic = take_dword(&mut data)?;
    let version = take_dword(&mut data)?;
    let flags = take_dword(&mut data)?;
    if (wininet && magic != WININET_SETTINGS_MAGIC)
        || (!wininet
            && (magic != WINHTTP_SETTINGS_MAGIC
                || version != 0
                || !matches!(flags, PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY)))
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let proxy = take_text(&mut data)?;
    let bypass = take_text(&mut data)?;
    let script = if wininet { take_text(&mut data)? } else { &[] };
    let named = flags & PROXY_TYPE_PROXY != 0;
    Ok(Settings {
        proxy: (named && (!wininet || !proxy.is_empty())).then_some(proxy),
        bypass: (named && (!wininet || !bypass.is_empty())).then_some(bypass),
        script: (flags & PROXY_USE_PAC_SCRIPT != 0 && !script.is_empty()).then_some(script),
        auto_detect: flags & PROXY_AUTODETECT_SETTINGS != 0,
    })
}

// Reuse the Internet Options record for WinINet's host-list query. No
// GlobalAlloc strings or PAC script are needed to decide a static match.
pub(crate) fn wininet_proxy_bypass() -> Result<Option<Vec<u8>>, u32> {
    Ok(discovery::current(false)?.bypass.clone())
}

pub(super) fn static_configuration() -> Result<(Option<String>, String), u32> {
    let record = load(HKLM, WINHTTP_SETTINGS)?;
    let settings = decode(record.as_deref(), false)?;
    let text = |bytes: &[u8]| {
        if bytes.is_ascii() {
            Ok(String::from_utf8_lossy(bytes).into_owned())
        } else {
            Err(err::ERROR_INVALID_DATA)
        }
    };
    Ok((
        settings.proxy.map(text).transpose()?,
        text(settings.bypass.unwrap_or_default())?,
    ))
}

pub(super) fn require_direct_default() -> Result<(), u32> {
    let record = load(HKLM, WINHTTP_SETTINGS)?;
    if decode(record.as_deref(), false)?.proxy.is_some() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

pub(super) fn require_direct_wininet() -> Result<(), u32> {
    let current = discovery::current(false)?;
    if current.proxy.is_some() || current.script.is_some() || current.auto_detect {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

unsafe fn push_ascii(record: &mut Vec<u8>, text: LPCWSTR) -> Result<(), u32> {
    let len_at = record.len();
    record.extend_from_slice(&0u32.to_le_bytes());
    if text.is_null() {
        return Ok(());
    }
    for index in 0..DEFAULT_MAX_STR_LEN {
        let unit = read_unaligned(text.add(index));
        if unit == 0 {
            record[len_at..len_at + 4].copy_from_slice(&(index as u32).to_le_bytes());
            return Ok(());
        }
        if unit > 0x7f {
            return Err(ERROR_INVALID_PARAMETER);
        }
        record.push(unit as u8);
    }
    Err(ERROR_INVALID_PARAMETER)
}

pub(super) unsafe fn set_default(info: *const WINHTTP_PROXY_INFO) -> Result<(), u32> {
    settings::commit(encode_default(info)?, None)
}

unsafe fn encode_default(info: *const WINHTTP_PROXY_INFO) -> Result<Vec<u8>, u32> {
    if info.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let access_type = read_unaligned(std::ptr::addr_of!((*info).access_type));
    let mut data = Vec::new();
    data.extend_from_slice(&WINHTTP_SETTINGS_MAGIC.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    match access_type {
        WINHTTP_ACCESS_TYPE_NO_PROXY => {
            data.extend_from_slice(&PROXY_TYPE_DIRECT.to_le_bytes());
            data.extend_from_slice(&[0; 8]);
        }
        WINHTTP_ACCESS_TYPE_NAMED_PROXY => {
            let proxy = read_unaligned(std::ptr::addr_of!((*info).proxy));
            if proxy.is_null() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let bypass = read_unaligned(std::ptr::addr_of!((*info).bypass));
            data.extend_from_slice(&PROXY_TYPE_PROXY.to_le_bytes());
            push_ascii(&mut data, proxy)?;
            push_ascii(&mut data, bypass)?;
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    Ok(data)
}

// Ownership transfers to the guest only after every allocation succeeds.
struct ProxyString(LPWSTR);

impl ProxyString {
    unsafe fn new(input: Option<&[u8]>) -> Result<Self, u32> {
        let Some(bytes) = input else {
            return Ok(Self(null_mut()));
        };
        let size = (bytes.len() + 1) * 2; // decode bounds each string to DEFAULT_MAX_STR_LEN
        let ptr = GlobalAlloc(0, size).cast::<u16>();
        if ptr.is_null() {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        for (i, &b) in bytes.iter().enumerate() {
            write_unaligned(ptr.add(i), u16::from(b));
        }
        write_unaligned(ptr.add(bytes.len()), 0);
        Ok(Self(ptr))
    }

    fn into_raw(self) -> LPWSTR {
        let ptr = self.0;
        std::mem::forget(self);
        ptr
    }
}

impl Drop for ProxyString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0.cast());
            }
        }
    }
}

pub(super) unsafe fn get_default(info: *mut WINHTTP_PROXY_INFO) -> Result<(), u32> {
    if info.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let record = load(HKLM, WINHTTP_SETTINGS)?;
    let settings = decode(record.as_deref(), false)?;
    let access_type = if settings.proxy.is_some() {
        WINHTTP_ACCESS_TYPE_NAMED_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    };
    let proxy = ProxyString::new(settings.proxy)?;
    let bypass = ProxyString::new(settings.bypass)?;
    write_unaligned(
        info,
        WINHTTP_PROXY_INFO {
            access_type,
            proxy: proxy.into_raw(),
            bypass: bypass.into_raw(),
        },
    );
    Ok(())
}

pub(super) unsafe fn get_current_user(
    out: *mut WINHTTP_CURRENT_USER_IE_PROXY_CONFIG,
) -> Result<(), u32> {
    if out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let settings = discovery::current(false)?;
    let proxy = ProxyString::new(settings.proxy.as_deref())?;
    let bypass = ProxyString::new(settings.bypass.as_deref())?;
    let script = ProxyString::new(settings.script.as_deref())?;
    write_unaligned(
        out,
        WINHTTP_CURRENT_USER_IE_PROXY_CONFIG {
            auto_detect: settings.auto_detect as BOOL,
            auto_config_url: script.into_raw(),
            proxy: proxy.into_raw(),
            bypass: bypass.into_raw(),
        },
    );
    Ok(())
}

pub(super) fn finish(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => {
            crate::teb::set_last_error(0);
            TRUE
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    // Protect prior guest values when this test is run inside the full suite.
    struct Restore(HANDLE, &'static str, Option<Vec<u8>>);

    impl Restore {
        fn new(root: HANDLE, name: &'static str) -> Self {
            Self(root, name, load(root, name).unwrap())
        }
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(ref bytes) = self.2 {
                let _ = store(self.0, self.1, bytes);
            } else {
                unsafe {
                    crate::advapi32::RegDeleteKeyValueW(
                        self.0,
                        strings::to_wide_z(CONNECTIONS).as_ptr(),
                        strings::to_wide_z(self.1).as_ptr(),
                    );
                }
            }
        }
    }

    fn odd_wide(text: &str) -> Vec<u8> {
        let mut buf = vec![0xa5u8];
        buf.extend(
            strings::to_wide_z(text)
                .into_iter()
                .flat_map(u16::to_le_bytes),
        );
        buf
    }

    #[test]
    fn default_proxy_roundtrip_and_direct_only_boundary() {
        let _restore = Restore::new(HKLM, WINHTTP_SETTINGS);
        unsafe {
            let mut raw = [0xaau8; 26];
            let info = raw.as_mut_ptr().add(1).cast::<WINHTTP_PROXY_INFO>();
            let mut name = odd_wide("cache.invalid:8080");
            let mut bypass = odd_wide("<local>;*.invalid");
            write_unaligned(
                info,
                WINHTTP_PROXY_INFO {
                    access_type: WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    proxy: name.as_mut_ptr().add(1).cast(),
                    bypass: bypass.as_mut_ptr().add(1).cast(),
                },
            );
            assert_eq!(WinHttpSetDefaultProxyConfiguration(info), TRUE);
            assert_eq!(crate::teb::last_error(), 0);
            let saved = load(HKLM, WINHTTP_SETTINGS).unwrap().unwrap();
            assert_eq!(
                &saved[..16],
                &[24, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 18, 0, 0, 0]
            );
            assert_eq!(&saved[16..34], b"cache.invalid:8080");
            assert_eq!(&saved[34..38], &[17, 0, 0, 0]);
            assert_eq!(&saved[38..], b"<local>;*.invalid");
            // Neither the input storage nor an ambient host setting owns the returned strings.
            name.fill(0);
            bypass.fill(0);
            assert_eq!(WinHttpGetDefaultProxyConfiguration(info), TRUE);
            let copy = read_unaligned(info);
            assert_eq!(copy.access_type, WINHTTP_ACCESS_TYPE_NAMED_PROXY);
            assert_eq!(strings::from_wide(copy.proxy), "cache.invalid:8080");
            assert_eq!(strings::from_wide(copy.bypass), "<local>;*.invalid");
            assert!(GlobalFree(copy.proxy.cast()).is_null());
            assert!(GlobalFree(copy.bypass.cast()).is_null());
            assert_eq!((raw[0], raw[25]), (0xaa, 0xaa));
            assert_eq!(WinHttpOpen(null(), 0, null(), null(), 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let session = WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0);
            assert_ne!(session, 0);
            let opts = WINHTTP_AUTOPROXY_OPTIONS {
                dw_flags: 0x0004_0201,
                dw_auto_detect_flags: 3,
                lpsz_auto_config_url: null(),
                lpv_reserved: null_mut(),
                dw_reserved: 0,
                f_auto_logon_if_challenged: FALSE,
            };
            let uri = strings::to_wide_z("https://target.invalid/path");
            assert_eq!(
                WinHttpGetProxyForUrl(session, uri.as_ptr(), &opts, info),
                TRUE
            );
            let fallback = read_unaligned(info);
            assert_eq!(strings::from_wide(fallback.proxy), "cache.invalid:8080");
            assert!(GlobalFree(fallback.proxy.cast()).is_null());
            assert!(GlobalFree(fallback.bypass.cast()).is_null());

            // Invalid input must not overwrite an existing valid proxy.
            for (access_type, mut text) in [(3, odd_wide("ƒ")), (3, Vec::new()), (0, Vec::new())] {
                let proxy = if text.is_empty() {
                    null_mut()
                } else {
                    text.as_mut_ptr().add(1).cast()
                };
                write_unaligned(
                    info,
                    WINHTTP_PROXY_INFO {
                        access_type,
                        proxy,
                        bypass: null_mut(),
                    },
                );
                assert_eq!(WinHttpSetDefaultProxyConfiguration(info), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(
                    load(HKLM, WINHTTP_SETTINGS).unwrap().as_deref(),
                    Some(saved.as_slice())
                );
            }
            write_unaligned(
                info,
                WINHTTP_PROXY_INFO {
                    access_type: WINHTTP_ACCESS_TYPE_NO_PROXY,
                    proxy: null_mut(),
                    bypass: null_mut(),
                },
            );
            assert_eq!(WinHttpSetDefaultProxyConfiguration(info), TRUE);
            assert_eq!(
                WinHttpGetProxyForUrl(session, uri.as_ptr(), &opts, info),
                TRUE
            );
            assert_eq!(
                read_unaligned(info).access_type,
                WINHTTP_ACCESS_TYPE_NO_PROXY
            );
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(WinHttpGetDefaultProxyConfiguration(info), TRUE);
            let direct = read_unaligned(info);
            assert_eq!(direct.access_type, WINHTTP_ACCESS_TYPE_NO_PROXY);
            assert!(direct.proxy.is_null() && direct.bypass.is_null());
            assert_eq!(WinHttpCloseHandle(session), TRUE);
            let default_session = WinHttpOpen(null(), 0, null(), null(), 0);
            assert_ne!(default_session, 0);
            assert_eq!(WinHttpCloseHandle(default_session), TRUE);
        }
    }

    #[test]
    fn extended_settings_share_legacy_storage_and_detect_stale_writes() {
        let _restore = Restore::new(HKLM, WINHTTP_SETTINGS);
        unsafe {
            let session = WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0);
            assert_ne!(session, 0);
            let mut fields = [0xa5u8; 10];
            let version = fields.as_mut_ptr().add(1).cast::<u32>();
            let defaults = fields.as_mut_ptr().add(5).cast::<BOOL>();
            let mut bytes = [0xc3u8; 114];
            let out = bytes.as_mut_ptr().add(1).cast::<WINHTTP_PROXY_SETTINGS>();
            let mut name = odd_wide("host.invalid:8111");
            let mut bypass = odd_wide("*.bypass.invalid");
            let mut input = WINHTTP_PROXY_SETTINGS {
                size: 112,
                flags: PROXY_TYPE_PROXY,
                proxy: name.as_mut_ptr().add(1).cast(),
                bypass: bypass.as_mut_ptr().add(1).cast(),
                ..Default::default()
            };
            assert_eq!(WinHttpWriteProxySettings(session, TRUE, &input), 0);
            assert_eq!(WinHttpGetProxySettingsVersion(session, version), 0);
            let generation = read_unaligned(version);
            let absent = strings::to_wide_z("missing-connection");
            assert_eq!(
                WinHttpReadProxySettings(
                    session,
                    absent.as_ptr(),
                    FALSE,
                    FALSE,
                    version,
                    defaults,
                    out
                ),
                err::ERROR_FILE_NOT_FOUND
            );
            assert_eq!(bytes, [0xc3; 114]);
            assert_eq!(read_unaligned(defaults) as u32, 0xa5a5a5a5);
            assert_eq!(
                WinHttpReadProxySettings(session, null(), FALSE, FALSE, version, defaults, out),
                0
            );
            let result = read_unaligned(out);
            assert_eq!(
                (result.flags, result.version),
                (PROXY_TYPE_PROXY, generation)
            );
            assert_eq!(
                (read_unaligned(version), read_unaligned(defaults)),
                (generation, FALSE)
            );
            assert_eq!(strings::from_wide(result.proxy), "host.invalid:8111");
            assert_eq!(strings::from_wide(result.bypass), "*.bypass.invalid");
            assert_eq!(
                static_configuration().unwrap().0.as_deref(),
                Some("host.invalid:8111")
            );
            assert_eq!(WinHttpWriteProxySettings(session, FALSE, out), 0);
            assert_eq!(WinHttpGetProxySettingsVersion(session, version), 0);
            assert_eq!(read_unaligned(version), generation);
            WinHttpFreeProxySettings(out);
            WinHttpFreeProxySettings(out);
            assert!(read_unaligned(out).proxy.is_null() && read_unaligned(out).bypass.is_null());
            assert_eq!((bytes[0], bytes[113]), (0xc3, 0xc3));
            assert_eq!((fields[0], fields[9]), (0xa5, 0xa5));
            let mut direct = WINHTTP_PROXY_INFO {
                access_type: WINHTTP_ACCESS_TYPE_NO_PROXY,
                proxy: null_mut(),
                bypass: null_mut(),
            };
            assert_eq!(WinHttpSetDefaultProxyConfiguration(&mut direct), TRUE);
            input.version = generation;
            assert_eq!(WinHttpWriteProxySettings(session, FALSE, &input), 1306);
            assert_eq!(static_configuration().unwrap().0, None);
            assert_eq!(
                WinHttpReadProxySettings(
                    session,
                    absent.as_ptr(),
                    TRUE,
                    TRUE,
                    version,
                    defaults,
                    out
                ),
                0
            );
            assert_eq!(read_unaligned(defaults), TRUE);
            assert_ne!(read_unaligned(version), generation);
            assert_eq!(
                read_unaligned(out).flags,
                PROXY_TYPE_DIRECT | PROXY_AUTODETECT_SETTINGS
            );
            assert_eq!(
                WinHttpWriteProxySettings(session, TRUE, out),
                err::ERROR_NOT_SUPPORTED
            );
            WinHttpFreeProxySettings(out);
            assert_eq!(WinHttpResetAutoProxy(session, 1), ERROR_INVALID_PARAMETER);
            assert_eq!(WinHttpResetAutoProxy(session, 0x20010), ERROR_INVALID_PARAMETER);
            assert_eq!(WinHttpResetAutoProxy(session, 0x80020008), ERROR_INVALID_PARAMETER);
            let previous = read_unaligned(version);
            assert_eq!(WinHttpResetAutoProxy(session, 0x2ffff), 12178);
            assert_eq!(WinHttpResetAutoProxy(session, 0x70008), 12178);
            assert_eq!(WinHttpGetProxySettingsVersion(session, version), 0);
            assert_eq!(read_unaligned(version), previous);
            let mut resolver = 0;
            assert_eq!(WinHttpCreateProxyResolver(session, &mut resolver), 0);
            assert_eq!(
                WinHttpResetAutoProxy(resolver, 0x2ffff),
                ERROR_WINHTTP_INCORRECT_HANDLE_TYPE
            );
            assert_eq!(WinHttpCloseHandle(resolver), TRUE);
            assert_eq!(WinHttpCloseHandle(session), TRUE);
            assert_eq!(
                WinHttpGetProxySettingsVersion(session, version),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                WinHttpWriteProxySettings(session, TRUE, &input),
                ERROR_INVALID_HANDLE
            );
            WinHttpFreeProxySettings(null_mut());
        }
    }

    #[test]
    fn current_user_connection_fields_and_truncation_checks() {
        use crate::misc::wininet::InternetInitializeAutoProxyDll;
        let _restore = Restore::new(HKCU, WININET_SETTINGS);
        let mut data = vec![0x46, 0, 0, 0, 7, 0, 0, 0, 14, 0, 0, 0];
        let fields = [
            "proxy.invalid",
            "bypass.invalid",
            "http://pac.invalid/proxy.pac",
        ];
        for text in fields {
            data.extend_from_slice(&(text.len() as u32).to_le_bytes());
            data.extend_from_slice(text.as_bytes());
        }
        for n in 0..data.len() {
            assert!(matches!(
                decode(Some(&data[..n]), true),
                Err(err::ERROR_INVALID_DATA)
            ));
        }
        store(HKCU, WININET_SETTINGS, &data).unwrap();
        assert_eq!(
            wininet_proxy_bypass().unwrap().as_deref(),
            Some(fields[1].as_bytes())
        );
        unsafe {
            assert_eq!(
                crate::misc::wininet::IsHostInProxyBypassList(3, b"bypass.invalid!".as_ptr(), 14,),
                TRUE
            );
            let first = discovery::current(false).unwrap();
            assert_eq!(InternetInitializeAutoProxyDll(0), TRUE);
            let second = discovery::current(false).unwrap();
            assert!(!std::sync::Arc::ptr_eq(&first, &second));
            assert_eq!(second.bypass, first.bypass);
            let mut raw = [0u8; 34];
            let info = raw.as_mut_ptr().add(1).cast();
            assert_eq!(WinHttpGetIEProxyConfigForCurrentUser(info), TRUE);
            let result = read_unaligned(info);
            assert_eq!(result.auto_detect, TRUE);
            for (p, expected) in [result.proxy, result.bypass, result.auto_config_url]
                .into_iter()
                .zip(fields)
            {
                assert_eq!(strings::from_wide(p), expected);
                assert!(GlobalFree(p.cast()).is_null());
            }
            data[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
            store(HKCU, WININET_SETTINGS, &data).unwrap();
            assert_eq!(InternetInitializeAutoProxyDll(0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(wininet_proxy_bypass(), Err(err::ERROR_INVALID_DATA));
            assert_eq!(WinHttpGetIEProxyConfigForCurrentUser(info), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
        }
    }

    type Event = (usize, usize, u32, u32, [usize; 2]);
    static COMPLETION: std::sync::Mutex<Option<std::sync::mpsc::Sender<Event>>> =
        std::sync::Mutex::new(None);

    unsafe extern "win64" fn notify(
        handle: usize,
        context: usize,
        status: u32,
        info: *const u8,
        size: u32,
    ) {
        let payload = if size == 16 && !info.is_null() {
            read_unaligned(info.cast::<[usize; 2]>())
        } else if size == 0 && info.is_null() {
            [0; 2]
        } else {
            [usize::MAX; 2]
        };
        let mut kind = 0u32;
        let mut len = 4;
        WinHttpQueryOption(handle, 9, std::ptr::addr_of_mut!(kind).cast(), &mut len);
        if let Some(sender) = COMPLETION.lock().unwrap().as_ref() {
            let _ = sender.send((handle, context, status, kind, payload));
        }
    }

    #[test]
    fn resolver_delivers_static_results_and_errors_without_discovery() {
        let _restore = Restore::new(HKLM, WINHTTP_SETTINGS);
        let (sender, receiver) = std::sync::mpsc::channel();
        *COMPLETION.lock().unwrap() = Some(sender);
        let next = || {
            receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
        };
        unsafe {
            let mut name = strings::to_wide_z("proxy.invalid:8123");
            let mut bypass = strings::to_wide_z("*.intranet.invalid");
            let mut settings = WINHTTP_PROXY_INFO {
                access_type: WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                proxy: name.as_mut_ptr(),
                bypass: bypass.as_mut_ptr(),
            };
            assert_eq!(WinHttpSetDefaultProxyConfiguration(&mut settings), TRUE);
            let session = WinHttpOpen(
                null(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                null(),
                null(),
                0x1000_0000,
            );
            assert_ne!(session, 0);
            let callback = notify as *const () as usize;
            assert_eq!(
                WinHttpSetStatusCallback(session, callback, 0x0120_0000, 0),
                0
            );
            let mut raw_handle = [0x91u8; 10];
            let out = raw_handle.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(WinHttpCreateProxyResolver(0, out), ERROR_INVALID_HANDLE);
            assert_eq!(WinHttpCreateProxyResolver(session, out), 0);
            let resolver = read_unaligned(out);
            assert_eq!((raw_handle[0], raw_handle[9]), (0x91, 0x91));
            assert_ne!(resolver, 0);
            assert_eq!(
                WinHttpCreateProxyResolver(resolver, out),
                ERROR_WINHTTP_INCORRECT_HANDLE_TYPE
            );
            assert_eq!(WinHttpCloseHandle(session), TRUE);

            let mut bytes = [0x59u8; 18];
            let raw = bytes.as_mut_ptr().add(1).cast::<WINHTTP_PROXY_RESULT>();
            let mut opts = WINHTTP_AUTOPROXY_OPTIONS {
                dw_flags: 1,
                dw_auto_detect_flags: 3,
                lpsz_auto_config_url: null(),
                lpv_reserved: null_mut(),
                dw_reserved: 0,
                f_auto_logon_if_challenged: FALSE,
            };
            let url = strings::to_wide_z("https://external.invalid/path");
            let token = 0x3101_4400_0123_1234usize;
            assert_eq!(WinHttpGetProxyResult(resolver, raw), 12019);
            assert_eq!(bytes, [0x59; 18]);
            let mut extended = [0x7au8; 34];
            let ext = extended
                .as_mut_ptr()
                .add(1)
                .cast::<WINHTTP_PROXY_RESULT_EX>();
            assert_eq!(WinHttpGetProxyResultEx(resolver, ext), 12019);
            assert_eq!(extended, [0x7a; 34]);
            assert_eq!(
                WinHttpGetProxyForUrlEx(resolver, url.as_ptr(), &opts, token),
                12178
            );
            opts.dw_flags |= 0x200;
            assert_eq!(
                WinHttpGetProxyForUrlEx(resolver, url.as_ptr(), &opts, token),
                err::ERROR_IO_PENDING
            );
            assert_eq!(next(), (resolver, token, 0x0100_0000, 4, [0, 0]));
            assert_eq!(WinHttpGetProxyResult(resolver, raw), 0);
            let first = read_unaligned(raw);
            assert_eq!(first.count, 1);
            let entry = read_unaligned(first.entries);
            assert_eq!(
                (entry.proxy, entry.bypass, entry.scheme, entry.port),
                (TRUE, FALSE, 1, 8123)
            );
            assert_eq!(strings::from_wide(entry.name), "proxy.invalid");
            assert_eq!(WinHttpGetProxyResultEx(resolver, ext), 0);
            let extra = read_unaligned(ext);
            assert_eq!(extra.result.count, 1);
            assert!(extra.detection_handle.is_null());
            assert_eq!(extra.interface_affinity, 0);
            assert_ne!(extra.result.entries, first.entries);
            assert_eq!(read_unaligned(extra.result.entries).port, 8123);
            let mut second = std::mem::MaybeUninit::<WINHTTP_PROXY_RESULT>::uninit();
            assert_eq!(WinHttpGetProxyResult(resolver, second.as_mut_ptr()), 0);
            let mut second = second.assume_init();
            assert_ne!(second.entries, first.entries);
            WinHttpFreeProxyResult(raw);
            assert_eq!(&bytes[1..17], &[0; 16]);
            assert_eq!((bytes[0], bytes[17]), (0x59, 0x59));
            WinHttpFreeProxyResult(raw);
            assert_eq!(
                strings::from_wide(read_unaligned(second.entries).name),
                "proxy.invalid"
            );
            WinHttpFreeProxyResult(&mut second);
            assert_eq!(second.count, 0);
            assert!(second.entries.is_null());

            let mut selection = [0x42u8; 8];
            assert_eq!(
                WinHttpGetProxyForUrlEx2(resolver, url.as_ptr(), &opts, 1, null_mut(), token),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WinHttpGetProxyForUrlEx2(
                    resolver,
                    url.as_ptr(),
                    &opts,
                    8,
                    selection.as_mut_ptr(),
                    token
                ),
                err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(selection, [0x42; 8]);
            opts.dw_flags |= 0x800;
            assert_eq!(
                WinHttpGetProxyForUrlEx2(resolver, url.as_ptr(), &opts, 0, null_mut(), token),
                err::ERROR_NOT_SUPPORTED
            );
            opts.dw_flags &= !0x800;
            opts.dw_flags |= 0x20000;
            assert_eq!(
                WinHttpGetProxyForUrlEx2(resolver, url.as_ptr(), &opts, 0, null_mut(), token),
                12178
            );
            opts.dw_flags &= !0x20000;
            assert!(receiver.try_recv().is_err());
            // Rejected interface requests do not invalidate the previous route.
            assert_eq!(WinHttpGetProxyResult(resolver, raw), 0);
            let prior = read_unaligned(read_unaligned(raw).entries);
            assert_eq!(prior.port, 8123);
            WinHttpFreeProxyResult(raw);

            let local = strings::to_wide_z("http://host.intranet.invalid/path");
            assert_eq!(
                WinHttpGetProxyForUrlEx2(resolver, local.as_ptr(), &opts, 0, null_mut(), token),
                err::ERROR_IO_PENDING
            );
            assert_eq!(next(), (resolver, token, 0x0100_0000, 4, [0, 0]));
            assert_eq!(WinHttpGetProxyResult(resolver, raw), 0);
            let entry = read_unaligned(read_unaligned(raw).entries);
            assert_eq!((entry.proxy, entry.bypass, entry.port), (FALSE, TRUE, 0));
            assert!(entry.name.is_null());
            WinHttpFreeProxyResult(raw);

            // A truncated guest setting produces a real asynchronous
            // REQUEST_ERROR and invalidates the previous successful route.
            store(HKLM, WINHTTP_SETTINGS, &[0x18, 0, 0]).unwrap();
            assert_eq!(
                WinHttpGetProxyForUrlEx(resolver, url.as_ptr(), &opts, token),
                err::ERROR_IO_PENDING
            );
            assert_eq!(
                next(),
                (
                    resolver,
                    token,
                    0x0020_0000,
                    4,
                    [6, err::ERROR_INVALID_DATA as usize]
                )
            );
            assert_eq!(WinHttpGetProxyResult(resolver, raw), 12019);
            assert_eq!(WinHttpCloseHandle(resolver), TRUE);
            assert_eq!(WinHttpGetProxyResult(resolver, raw), ERROR_INVALID_HANDLE);
            assert_eq!(
                strings::from_wide(read_unaligned(extra.result.entries).name),
                "proxy.invalid"
            );
            WinHttpFreeProxyResultEx(ext);
            WinHttpFreeProxyResultEx(ext);
            assert_eq!(&extended[1..33], &[0; 32]);
            assert_eq!((extended[0], extended[33]), (0x7a, 0x7a));
            assert_eq!(WinHttpGetProxyResultEx(resolver, ext), ERROR_INVALID_HANDLE);
        }
        *COMPLETION.lock().unwrap() = None;
    }

    #[test]
    fn auto_proxy_validates_handle_and_options_before_discovery() {
        unsafe {
            assert_eq!(WinHttpGetProxyForUrl(0, null(), null(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            let mut location = usize::MAX as LPWSTR;
            assert_eq!(WinHttpDetectAutoProxyConfigUrl(0, &mut location), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(location as usize, usize::MAX);
            assert_eq!(WinHttpDetectAutoProxyConfigUrl(2, &mut location), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_WINHTTP_AUTODETECTION_FAILED);
            assert!(location.is_null());
            let h = WinHttpOpen(null(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0);
            assert_ne!(h, 0);
            let input = strings::to_wide_z("https://example.invalid/");
            let mut info = WINHTTP_PROXY_INFO {
                access_type: 777,
                proxy: null_mut(),
                bypass: null_mut(),
            };
            for flags in [0, 1, 2, 3, 0x200] {
                let opts = WINHTTP_AUTOPROXY_OPTIONS {
                    dw_flags: flags,
                    dw_auto_detect_flags: 0,
                    lpsz_auto_config_url: null(),
                    lpv_reserved: null_mut(),
                    dw_reserved: 0,
                    f_auto_logon_if_challenged: FALSE,
                };
                assert_eq!(
                    WinHttpGetProxyForUrl(h, input.as_ptr(), &opts, &mut info),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(info.access_type, 777);
            }
            for (mode,status) in [(0x20000,12178), (0x30000,ERROR_INVALID_PARAMETER)] {
                let opts=WINHTTP_AUTOPROXY_OPTIONS {
                    dw_flags: mode | 0x201, dw_auto_detect_flags: 2, lpsz_auto_config_url: null(),
                    lpv_reserved: null_mut(), dw_reserved: 0, f_auto_logon_if_challenged: FALSE,
                };
                assert_eq!(WinHttpGetProxyForUrl(h,input.as_ptr(),&opts,&mut info), FALSE);
                assert_eq!(crate::teb::last_error(), status);
                assert_eq!(info.access_type,777);
            }
            assert_eq!(WinHttpCloseHandle(h), TRUE);
        }
    }
}
