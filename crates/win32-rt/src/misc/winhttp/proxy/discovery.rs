//! Guest Internet Options refresh and WPAD discovery. The single-argument
//! WinINet initializer only refreshes the registry state. It is not the
//! JSProxy script-loading entry point with a similar name.
//! https://learn.microsoft.com/windows/win32/api/winineti/nf-winineti-internetinitializeautoproxydll
//! https://learn.microsoft.com/windows/win32/api/winineti/nf-winineti-detectautoproxyurl

use super::*;
use crate::misc::dnsapi;
use std::sync::{Arc, Mutex};

pub(super) struct Configuration {
    source: Option<Vec<u8>>,
    pub(super) proxy: Option<Vec<u8>>,
    pub(super) bypass: Option<Vec<u8>>,
    pub(super) script: Option<Vec<u8>>,
    pub(super) auto_detect: bool,
}

static CONFIG: Mutex<Option<Arc<Configuration>>> = Mutex::new(None);

// The process-local registry can also be modified outside the WinINet
// APIs. Compare the exact blob before using a snapshot, and never fall
// back to stale data when a new record is malformed.
pub(super) fn current(refresh: bool) -> Result<Arc<Configuration>, u32> {
    let mut current = CONFIG.lock().map_err(|_| err::ERROR_GEN_FAILURE)?;
    let source = load(HKCU, WININET_SETTINGS)?;
    if !refresh {
        if let Some(snapshot) = current
            .as_ref()
            .filter(|snapshot| snapshot.source == source)
        {
            return Ok(snapshot.clone());
        }
    }
    *current = None;
    let settings = decode(source.as_deref(), true)?;
    let result = Arc::new(Configuration {
        proxy: settings.proxy.map(ToOwned::to_owned),
        bypass: settings.bypass.map(ToOwned::to_owned),
        script: settings.script.map(ToOwned::to_owned),
        auto_detect: settings.auto_detect,
        source,
    });
    *current = Some(result.clone());
    Ok(result)
}

pub(in crate::misc) fn refresh_wininet_settings() -> Result<(), u32> {
    current(true).map(drop)
}

unsafe fn cached_wpad(mut entries: *const dnsapi::DnsCacheEntry) -> bool {
    while !entries.is_null() {
        let entry = entries.read_unaligned();
        if entry.r#type == dnsapi::DNS_TYPE_A && !entry.name.is_null() {
            let name = strings::read_wide_z(entry.name, 6);
            if name.eq_ignore_ascii_case("wpad") || name.eq_ignore_ascii_case("wpad.") {
                return true;
            }
        }
        entries = entry.next;
    }
    false
}

// No DHCP lease provider or external DNS call. Only the guest's unexpired
// DNS A cache entry qualifies. A manually configured PAC URL is never
// returned as a discovery result, and the script itself is never fetched.
pub(in crate::misc) fn discover_proxy(flags: u32) -> Result<&'static str, u32> {
    if flags == 0 || flags & !3 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & 2 != 0 && !state::is_offline_mode() {
        let mut table = null_mut();
        unsafe {
            if dnsapi::DnsGetCacheDataTable(&mut table) != FALSE {
                let found = cached_wpad(table);
                dnsapi::DnsFree(table.cast(), dnsapi::DNS_FREE_FLAT);
                if found {
                    return Ok("http://wpad/wpad.dat");
                }
            }
        }
    }
    Err(ERROR_WINHTTP_AUTODETECTION_FAILED)
}

pub(in crate::misc::winhttp) unsafe fn discover_wide(
    flags: u32,
    out: *mut LPWSTR,
) -> Result<(), u32> {
    if out.is_null() || flags == 0 || flags & !3 != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    write_unaligned(out, null_mut());
    let url = discover_proxy(flags)?;
    let result = ProxyString::new(Some(url.as_bytes()))?;
    write_unaligned(out, result.into_raw());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_cached_a_records_can_discover_a_script() {
        let valid = strings::to_wide_z("WPAD.");
        let invalid = strings::to_wide_z("wpad.invalid");
        let mut record = dnsapi::DnsCacheEntry {
            next: null_mut(),
            name: valid.as_ptr(),
            r#type: dnsapi::DNS_TYPE_A,
            data_length: 0,
            flags: 0,
        };
        unsafe {
            assert!(cached_wpad(&record));
            record.r#type = dnsapi::DNS_TYPE_AAAA;
            assert!(!cached_wpad(&record));
            record.r#type = dnsapi::DNS_TYPE_A;
            record.name = invalid.as_ptr();
            assert!(!cached_wpad(&record));
            assert!(!cached_wpad(std::ptr::null()));
        }
        assert_eq!(discover_proxy(1), Err(ERROR_WINHTTP_AUTODETECTION_FAILED));
        assert_eq!(discover_proxy(4), Err(ERROR_INVALID_PARAMETER));
    }
}
