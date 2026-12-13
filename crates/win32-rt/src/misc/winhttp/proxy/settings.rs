// ABI from Wine 12.0-rc2 include/winhttp.h (Copyright 2007 Francois Gouget)
// and dlls/winhttp/session.c (Copyright 2008 Hans Leidekker for CodeWeavers).
// LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md. Microsoft WinSDK winhttp.h
// gives the SAL contracts and WINHTTP_PROXY_TYPE_* values:
// https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/winhttp.h
//
// Wine returns ERROR_WINHTTP_AUTO_PROXY_SERVICE_ERROR for this family.
// Implement the static default connection against the same guest record
// used by WinHttpGetDefaultProxyConfiguration and the static resolver.

use super::*;
use std::collections::HashSet;
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{LazyLock, Mutex};

const ERROR_REVISION_MISMATCH: u32 = 1306;

#[repr(C)]
#[derive(Default)]
pub struct WINHTTP_PROXY_SETTINGS {
    pub size: u32,
    pub flags: u32,
    pub version: u32,
    pub connection: LPWSTR,
    pub proxy: LPWSTR,
    pub bypass: LPWSTR,
    pub auto_config_url: LPWSTR,
    pub secondary_url: LPWSTR,
    pub discovery_flags: u32,
    pub last_known_url: LPWSTR,
    pub reload_delay: u32,
    pub last_detect: FILETIME,
    pub ip_count: u32,
    pub interfaces: *mut u32,
    pub network_count: u32,
    pub network_keys: *mut [u8; 128],
}

const SIZE: u32 = std::mem::size_of::<WINHTTP_PROXY_SETTINGS>() as u32;
const _: () = {
    assert!(SIZE == 112);
    assert!(std::mem::offset_of!(WINHTTP_PROXY_SETTINGS, connection) == 16);
    assert!(std::mem::offset_of!(WINHTTP_PROXY_SETTINGS, last_detect) == 76);
    assert!(std::mem::offset_of!(WINHTTP_PROXY_SETTINGS, interfaces) == 88);
    assert!(std::mem::offset_of!(WINHTTP_PROXY_SETTINGS, network_keys) == 104);
};

fn session_error(session: usize) -> Option<u32> {
    HANDLES
        .with(session, |handle| match handle {
            WinHttpHandle::Session(s) if !s.callback.wininet() => None,
            WinHttpHandle::Session(_) => Some(ERROR_INVALID_HANDLE),
            _ => Some(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE),
        })
        .unwrap_or(Some(ERROR_INVALID_HANDLE))
}

// The legacy WinHttpSettings record has a reserved zero field, not a
// counter. Keep the generation in the process and notice registry changes
// made outside these APIs the next time the record is observed.
struct Revision {
    generation: u32,
    last: Option<Vec<u8>>,
}

static REVISION: Mutex<Revision> = Mutex::new(Revision {
    generation: 0,
    last: None,
});

impl Revision {
    fn observe(&mut self, record: Option<Vec<u8>>) {
        if self.last != record {
            self.last = record;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn refresh(&mut self) -> Result<(), u32> {
        let record = load(HKLM, WINHTTP_SETTINGS)?;
        decode(record.as_deref(), false)?;
        self.observe(record);
        Ok(())
    }
}

pub(super) fn commit(data: Vec<u8>, expected: Option<u32>) -> Result<(), u32> {
    let mut revision = REVISION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(version) = expected {
        revision.refresh()?;
        if version != revision.generation {
            return Err(ERROR_REVISION_MISMATCH);
        }
    }
    store(HKLM, WINHTTP_SETTINGS, &data)?;
    revision.observe(Some(data));
    Ok(())
}

pub unsafe extern "win64" fn WinHttpGetProxySettingsVersion(session: usize, out: *mut u32) -> u32 {
    if let Some(error) = session_error(session) {
        return error;
    }
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut revision = REVISION.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(error) = revision.refresh() {
        return error;
    }
    write_unaligned(out, revision.generation);
    0
}

// Only allocations returned by this API can be freed here. Counts, extra
// pointers and connection values in guest memory do not convey ownership.
static STRINGS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

unsafe fn read_static(
    fallback: bool,
    auto_discover: bool,
) -> Result<(WINHTTP_PROXY_SETTINGS, BOOL), u32> {
    let (record, version) = {
        let mut revision = REVISION.lock().unwrap_or_else(|e| e.into_inner());
        revision.refresh()?;
        (revision.last.clone(), revision.generation)
    };
    let defaults = fallback || record.is_none();
    let data = decode(record.as_deref(), false)?;
    let proxy = ProxyString::new(data.proxy)?;
    let bypass = ProxyString::new(data.bypass.filter(|s| !s.is_empty()))?;
    let mut flags = if data.proxy.is_some() {
        PROXY_TYPE_PROXY
    } else {
        PROXY_TYPE_DIRECT
    };
    if defaults && auto_discover {
        // Advertise the caller's fallback preference without running WPAD.
        flags |= PROXY_AUTODETECT_SETTINGS;
    }
    let mut owned = STRINGS.lock().unwrap_or_else(|e| e.into_inner());
    for ptr in [proxy.0, bypass.0] {
        if !ptr.is_null() {
            owned.insert(ptr as usize);
        }
    }
    Ok((
        WINHTTP_PROXY_SETTINGS {
            size: SIZE,
            flags,
            version,
            proxy: proxy.into_raw(),
            bypass: bypass.into_raw(),
            ..Default::default()
        },
        defaults as BOOL,
    ))
}

pub unsafe extern "win64" fn WinHttpReadProxySettings(
    session: usize,
    connection: LPCWSTR,
    fallback: BOOL,
    auto_discover: BOOL,
    version: *mut u32,
    defaults: *mut BOOL,
    out: *mut WINHTTP_PROXY_SETTINGS,
) -> u32 {
    if let Some(error) = session_error(session) {
        return error;
    }
    if version.is_null() || defaults.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let named = !connection.is_null() && read_unaligned(connection) != 0;
    if named && fallback == FALSE {
        return err::ERROR_FILE_NOT_FOUND;
    }
    let (settings, returned) = match read_static(named, auto_discover != FALSE) {
        Ok(values) => values,
        Err(error) => return error,
    };
    write_unaligned(version, settings.version);
    write_unaligned(defaults, returned);
    write_unaligned(out, settings);
    0
}

pub unsafe extern "win64" fn WinHttpFreeProxySettings(settings: *mut WINHTTP_PROXY_SETTINGS) {
    if settings.is_null() || read_unaligned(addr_of!((*settings).size)) != SIZE {
        return;
    }
    for field in [
        addr_of_mut!((*settings).proxy),
        addr_of_mut!((*settings).bypass),
    ] {
        let ptr = read_unaligned(field);
        if !ptr.is_null()
            && STRINGS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(ptr as usize))
        {
            GlobalFree(ptr.cast());
            write_unaligned(field, null_mut());
        }
    }
}

pub unsafe extern "win64" fn WinHttpWriteProxySettings(
    session: usize,
    force: BOOL,
    input: *const WINHTTP_PROXY_SETTINGS,
) -> u32 {
    if let Some(error) = session_error(session) {
        return error;
    }
    if input.is_null() || read_unaligned(addr_of!((*input).size)) != SIZE {
        return ERROR_INVALID_PARAMETER;
    }
    let settings = read_unaligned(input);
    if settings.flags == 0 || settings.flags & !0xf != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if (!settings.connection.is_null() && read_unaligned(settings.connection) != 0)
        || settings.flags & (PROXY_USE_PAC_SCRIPT | PROXY_AUTODETECT_SETTINGS) != 0
        || !settings.auto_config_url.is_null()
        || !settings.secondary_url.is_null()
        || !settings.last_known_url.is_null()
        || settings.discovery_flags != 0
        || settings.reload_delay != 0
        || settings.last_detect.to_u64() != 0
        || settings.ip_count != 0
        || !settings.interfaces.is_null()
        || settings.network_count != 0
        || !settings.network_keys.is_null()
    {
        return err::ERROR_NOT_SUPPORTED;
    }
    let access_type = match settings.flags {
        PROXY_TYPE_DIRECT if settings.proxy.is_null() && settings.bypass.is_null() => {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        }
        PROXY_TYPE_PROXY if !settings.proxy.is_null() && read_unaligned(settings.proxy) != 0 => {
            WINHTTP_ACCESS_TYPE_NAMED_PROXY
        }
        PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY => return ERROR_INVALID_PARAMETER,
        _ => return err::ERROR_NOT_SUPPORTED, // no failover from a proxy to direct
    };
    let info = WINHTTP_PROXY_INFO {
        access_type,
        proxy: settings.proxy,
        bypass: settings.bypass,
    };
    let expected = (force == FALSE).then_some(settings.version);
    match encode_default(&info).and_then(|data| commit(data, expected)) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

// https://learn.microsoft.com/windows/win32/api/winhttp/nf-winhttp-winhttpresetautoproxy
pub unsafe extern "win64" fn WinHttpResetAutoProxy(session: usize, flags: u32) -> u32 {
    match HANDLES.with(session, |handle| {
        matches!(handle, WinHttpHandle::Session(s) if !s.callback.wininet())
    }) {
        None => return ERROR_INVALID_HANDLE,
        Some(false) => return ERROR_WINHTTP_INCORRECT_HANDLE_TYPE,
        Some(true) => (),
    }
    // WINHTTP_RESET_OUT_OF_PROC is required. The local resolver has no
    // persistent scripts or discovery service to notify. Never discard the
    // user's static configuration in lieu of resetting the service.
    let reset = flags & 0xffff;
    if flags & !0x7ffff != 0 || (reset != 0xffff && reset & !0xf != 0) {
        return ERROR_INVALID_PARAMETER;
    }
    // RESET_NOTIFY_NETWORK_CHANGED is not RUN_INPROCESS. Select only
    // the required OUT_OF_PROC bit before using the same provider gate
    // as the synchronous and asynchronous resolver. No in-process
    // configuration or live resolver is invalidated on service failure.
    match check_execution_mode(flags & 0x20000) {
        Err(status) => status,
        Ok(()) => ERROR_INVALID_PARAMETER,
    }
}
