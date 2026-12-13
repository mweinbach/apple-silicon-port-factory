// IE private entry points. Win64 contracts from Wine 12.0-rc2,
// dlls/urlmon/urlmon.spec and urlmon_main.c (Copyright 2000 Patrik
// Stridvall), LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.

use super::*;

// These private entry points have only DWORD parameters in Wine. No
// SQM telemetry sink, profile service or browser engine is enabled by
// default. Honor an explicit native DllRegistry provider for exactly the
// five verified private keys. Named lookup must never expose the key,
// including in the presence of an override. The provider is trusted by
// the embedding runtime, never selected by a guest argument or path.
#[derive(Clone, Copy)]
enum BrowserCall {
    Bits,
    Increment,
    Command,
    Emulation,
    Profile,
}

impl BrowserCall {
    fn dispatch<T>(self, disabled: T, call: impl FnOnce(*const ()) -> T) -> T {
        let (key, bit) = match self {
            Self::Bits => ("#410", 1),
            Self::Increment => ("#414", 2),
            Self::Command => ("#423", 4),
            Self::Emulation => ("#444", 8),
            Self::Profile => ("#446", 16),
        };
        let target = {
            let Ok(overrides) = crate::EXPORT_OVERRIDES.read() else {
                return disabled;
            };
            overrides
                .iter()
                .rev()
                .find(|(dll, name, _)| dll == "urlmon.dll" && name == key)
                .map(|(_, _, ptr)| ptr.0)
        };
        let Some(ptr) = target else {
            return disabled;
        };
        if ptr.is_null() || EXTRA_EXPORTS.iter().any(|e| e.ptr.0 == ptr) || crate::is_wine_stub(ptr)
        {
            return disabled;
        }
        // Call without registry locks. A provider may itself query URLMON.
        // Recursive entry to the same ordinal reaches the disabled policy.
        thread_local! {
            static ACTIVE:std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
        }
        let previous = ACTIVE.get();
        if previous & bit != 0 {
            return disabled;
        }
        ACTIVE.set(previous | bit);
        let result = call(ptr);
        ACTIVE.set(previous);
        result
    }
}

pub(super) unsafe extern "win64" fn log_sqm_bits(id: u32, bits: u32) -> i32 {
    BrowserCall::Bits.dispatch(0, |ptr| {
        let provider: unsafe extern "win64" fn(u32, u32) -> i32 = std::mem::transmute(ptr);
        provider(id, bits)
    })
}

pub(super) unsafe extern "win64" fn log_sqm_increment(id: u32, increment: u32) -> i32 {
    BrowserCall::Increment.dispatch(0, |ptr| {
        let provider: unsafe extern "win64" fn(u32, u32) -> i32 = std::mem::transmute(ptr);
        provider(id, increment)
    })
}

pub(super) unsafe extern "win64" fn log_sqm_command(a: u32, b: u32, c: u32, d: u32) {
    BrowserCall::Command.dispatch((), |ptr| {
        let provider: unsafe extern "win64" fn(u32, u32, u32, u32) = std::mem::transmute(ptr);
        provider(a, b, c, d)
    })
}

// Wine declares three DWORDs, not IUri* and out parameters. Do not cast
// them to addresses or synthesize a browser version from the user agent.
pub(super) unsafe extern "win64" fn map_emulation_state(a: u32, b: u32, c: u32) -> i32 {
    BrowserCall::Emulation.dispatch(0, |ptr| {
        let provider: unsafe extern "win64" fn(u32, u32, u32) -> i32 = std::mem::transmute(ptr);
        provider(a, b, c)
    })
}

pub(super) unsafe extern "win64" fn get_browser_profile(arg: u32) -> HRESULT {
    BrowserCall::Profile.dispatch(E_NOTIMPL, |ptr| {
        let provider: unsafe extern "win64" fn(u32) -> HRESULT = std::mem::transmute(ptr);
        provider(arg)
    })
}

// The guest does not provide an IE hit logger. Querying whether it is
// enabled must not cause a URL to be inspected, stored, or communicated.
pub unsafe extern "win64" fn IsLoggingEnabledA(_url: LPCSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn IsLoggingEnabledW(_url: LPCWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn WriteHitLogging(info: *const c_void) -> BOOL {
    // HIT_LOGGING_INFO, Win64 urlmon.h. Validate dwStructSize without
    // following either of the nested (potentially sensitive) strings.
    if info.is_null() || info.cast::<u32>().read_unaligned() != 56 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // HIT_LOGGING_INFO.StartTime and EndTime are inline SYSTEMTIMEs.
    // Empty timestamps are valid. Validate any supplied pair even when
    // the obsolete IE hit logging service is disabled.
    let time = |offset| {
        let value = info
            .cast::<u8>()
            .add(offset)
            .cast::<SYSTEMTIME>()
            .read_unaligned();
        if value.wYear
            | value.wMonth
            | value.wDay
            | value.wHour
            | value.wMinute
            | value.wSecond
            | value.wMilliseconds
            == 0
        {
            Ok(None)
        } else {
            crate::kernel32::time::systemtime_to_filetime(&value)
                .map(Some)
                .ok_or(())
        }
    };
    if !matches!((time(16), time(32)), (Ok(start),Ok(end)) if start.zip(end).is_none_or(|(a,b)| a <= b))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/aa741196(v=vs.85)
    // Disabled for every site. Neither a history write nor an outgoing
    // request would be a valid substitute for this retired IE service.
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn ShouldShowIntranetWarningSecband(_arg: u32) -> BOOL {
    // No Internet Explorer chrome in the offline runtime.
    FALSE
}

pub unsafe extern "win64" fn GetIUriPriv(uri: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if uri.is_null() {
        return E_INVALIDARG;
    }
    // A public IUri cannot be used as the private vtable. The native
    // implementation has no IUriPriv, so use Wine's unavailable result.
    if uri_ops::native(uri).is_some() {
        return E_NOTIMPL;
    }
    // An external COM server can register and expose its own private
    // interface in the guest. Resolve the IID only from a unique explicit
    // Interface registration, then let QueryInterface supply the owned
    // object. This never needs a guessed IID or private vtable layout.
    let iid = match private_uri_iid() {
        Ok(Some(iid)) => iid,
        Ok(None) => return E_NOTIMPL,
        Err(error) => return error,
    };
    match OwnedComPtr::query(uri, &IID_IUri).and_then(|public| OwnedComPtr::query(public.0, &iid)) {
        Ok(interface) => {
            out.write_unaligned(interface.into_raw());
            S_OK
        }
        Err(error) => error,
    }
}

fn private_uri_iid() -> Result<Option<Guid>, HRESULT> {
    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    let mut found = None;
    for name in zones::subkeys(HKCR, "Interface")? {
        if name.len() != 38 || !name.starts_with('{') || !name.ends_with('}') {
            continue;
        }
        let Some(id) = crate::misc::ole32::parse_guid_str(&name).map(Guid::from_bytes) else {
            continue;
        };
        if [
            IID_IUnknown,
            IID_IUri,
            IID_IUriContainer,
            builder::IID_IUriBuilderFactory,
            Guid::from_bytes([0; 16]),
        ]
        .contains(&id)
        {
            continue;
        }
        let key = format!(r"Interface\{name}");
        if zones::registry_text(HKCR, &key, "")
            .ok()
            .flatten()
            .as_deref()
            == Some("IUriPriv")
        {
            if found.replace(id).is_some() {
                return Err(E_NOINTERFACE);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_private_providers_forward_opaque_words_without_name_visibility_or_locks() {
        thread_local! {
            static COMMAND: std::cell::Cell<[u32;4]> = const { std::cell::Cell::new([0;4]) };
        }
        unsafe extern "win64" fn bits(id: u32, mask: u32) -> i32 {
            (id | mask) as i32
        }
        unsafe extern "win64" fn increment(id: u32, n: u32) -> i32 {
            id.wrapping_add(n) as i32
        }
        unsafe extern "win64" fn command(a: u32, b: u32, c: u32, d: u32) {
            COMMAND.set([a, b, c, d]);
        }
        unsafe extern "win64" fn map(a: u32, b: u32, c: u32) -> i32 {
            (a | b << 8 | c << 16) as i32
        }
        unsafe extern "win64" fn profile(value: u32) -> HRESULT {
            if crate::EXPORT_OVERRIDES.try_write().is_err() {
                return E_FAIL;
            }
            if get_browser_profile(value) != E_NOTIMPL {
                return E_FAIL;
            }
            value as HRESULT
        }
        struct Restore([(&'static str, *const ()); 5]);
        impl Drop for Restore {
            fn drop(&mut self) {
                let mut overrides = crate::EXPORT_OVERRIDES.write().unwrap();
                for (key, ptr) in self.0 {
                    if let Some(i) = overrides.iter().rposition(|(dll, name, f)| {
                        dll == "urlmon.dll" && name == key && f.0 == ptr
                    }) {
                        overrides.remove(i);
                    }
                }
            }
        }
        let providers = Restore([
            ("#410", bits as *const ()),
            ("#414", increment as *const ()),
            ("#423", command as *const ()),
            ("#444", map as *const ()),
            ("#446", profile as *const ()),
        ]);
        for (name, ptr) in providers.0 {
            crate::DllRegistry::register_export_override("urlmon.dll", name, ptr);
            assert_eq!(crate::lookup("urlmon.dll", name), None);
        }
        private_ordinals_have_no_public_aliases();
        unsafe {
            let invoke: unsafe extern "win64" fn(u32, u32) -> i32 =
                std::mem::transmute(crate::lookup_ordinal("urlmon.dll", 410).unwrap());
            assert_eq!(invoke(1, 0x80000000), i32::MIN + 1);
            assert_eq!(log_sqm_increment(0xffff_fffe, 5), 3);
            log_sqm_command(11, 22, 33, u32::MAX);
            assert_eq!(COMMAND.get(), [11, 22, 33, u32::MAX]);
            assert_eq!(map_emulation_state(3, 5, 7), 0x70503);
            assert_eq!(get_browser_profile(0x81234567), 0x81234567u32 as HRESULT);
            drop(providers);
            assert_eq!(invoke(1, 0x80000000), 0);
            assert_eq!(get_browser_profile(0), E_NOTIMPL);
            log_sqm_command(0, 0, 0, 0);
            assert_eq!(COMMAND.get(), [11, 22, 33, u32::MAX]);
        }
    }

    #[test]
    fn external_registered_uri_extension_yields_an_owned_com_reference() {
        const EXTENSION: Guid = guid("5242041a-5810-4ad7-9d09-b594f51308fb");
        const ROOT: HANDLE = 0x8000_0000usize as HANDLE;
        unsafe extern "win64" fn query(
            this: *mut ComObj<()>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IUri, EXTENSION])
        }
        static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        });
        let key = strings::to_wide_z(&format!(r"Interface\{EXTENSION:?}"));
        let text = strings::to_wide_z("IUriPriv");
        unsafe {
            let object = ComObj::new(table, ());
            let mut out = std::ptr::null_mut();
            assert_eq!(GetIUriPriv(object.cast(), &mut out), E_NOTIMPL);
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    ROOT,
                    key.as_ptr(),
                    std::ptr::null(),
                    1,
                    text.as_ptr().cast(),
                    (text.len() * 2) as u32
                ),
                0
            );
            let result = GetIUriPriv(object.cast(), &mut out);
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(ROOT, key.as_ptr(), std::ptr::null()),
                0
            );
            assert_eq!(crate::advapi32::RegDeleteKeyW(ROOT, key.as_ptr()), 0);
            assert_eq!(result, S_OK);
            assert_eq!(out, object.cast());
            assert_eq!(com_call_release(out), 1);
            assert_eq!(com_release(object), 0);
        }
    }

    #[test]
    fn private_ordinals_have_no_public_aliases() {
        let slots = [
            (
                111,
                "IsProtectedModeURL",
                security::is_protected_mode_url as *const (),
            ),
            (410, "LogSqmBits", log_sqm_bits as *const ()),
            (414, "LogSqmIncrement", log_sqm_increment as *const ()),
            (
                423,
                "LogSqmUXCommandOffsetInternal",
                log_sqm_command as *const (),
            ),
            (
                444,
                "MapUriToBrowserEmulationState",
                map_emulation_state as *const (),
            ),
            (
                446,
                "CoInternetGetBrowserProfile",
                get_browser_profile as *const (),
            ),
            (
                455,
                "FlushUrlmonZonesCache",
                features::flush_zones_cache as *const (),
            ),
        ];
        for (ordinal, alias, address) in slots {
            assert_eq!(crate::lookup_ordinal("urlmon.dll", ordinal), Some(address));
            assert_eq!(crate::lookup("urlmon.dll", alias), None);
            assert_eq!(crate::lookup("urlmon.dll", &format!("#{ordinal}")), None);
        }
    }

    #[test]
    fn private_interface_and_hit_logger_never_publish_data() {
        unsafe {
            let mut storage = [0xabu8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(GetIUriPriv(std::ptr::null_mut(), out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            let mut raw = std::ptr::null_mut();
            let url = strings::to_wide_z("https://site.invalid/");
            assert_eq!(CreateUri(url.as_ptr(), 0, 0, &mut raw), S_OK);
            let uri = OwnedComPtr(raw);
            out.write_unaligned(raw);
            assert_eq!(GetIUriPriv(uri.0, out), E_NOTIMPL);
            assert!(out.read_unaligned().is_null());
            assert_eq!((storage[0], storage[9]), (0xab, 0xab));
            assert_eq!(GetIUriPriv(uri.0, std::ptr::null_mut()), E_POINTER);
            assert_eq!(IsLoggingEnabledW(url.as_ptr()), FALSE);
            assert_eq!(IsLoggingEnabledA(std::ptr::null()), FALSE);
            assert_eq!(ShouldShowIntranetWarningSecband(0), FALSE);
            let mut hit = [0xefu8; 58];
            let info = hit.as_mut_ptr().add(1).cast::<u32>();
            let saved = crate::teb::last_error();
            info.write_unaligned(55);
            assert_eq!(WriteHitLogging(info.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            info.write_unaligned(56);
            assert_eq!(WriteHitLogging(info.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let start = SYSTEMTIME {
                wYear: 2024,
                wMonth: 3,
                wDay: 4,
                ..SYSTEMTIME::default()
            };
            let end = SYSTEMTIME { wDay: 3, ..start };
            let time = info.cast::<u8>().add(16).cast::<SYSTEMTIME>();
            time.write_unaligned(start);
            time.add(1).write_unaligned(end);
            assert_eq!(WriteHitLogging(info.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            time.add(1).write_unaligned(start);
            assert_eq!(WriteHitLogging(info.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn zone_and_disabled_browser_queries_preserve_last_error() {
        unsafe {
            let url = strings::to_wide_z("https://site.invalid/sample");
            let relative = strings::to_wide_z("relative");
            let mut odd = vec![0xab; url.len() * 2 + 2];
            let unaligned = odd.as_mut_ptr().add(1);
            std::ptr::copy_nonoverlapping(url.as_ptr().cast::<u8>(), unaligned, url.len() * 2);
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0x7123);
            assert_eq!(security::is_protected_mode_url(unaligned.cast()), TRUE);
            assert_eq!(security::is_protected_mode_url(relative.as_ptr()), FALSE);
            assert_eq!(security::is_protected_mode_url(std::ptr::null()), FALSE);
            assert_eq!(log_sqm_bits(0xdeadbeef, 0xffffffff), 0);
            assert_eq!(log_sqm_increment(7, 1), 0);
            log_sqm_command(1, 2, 3, 4);
            assert_eq!(map_emulation_state(1, 2, 3), 0);
            assert_eq!(get_browser_profile(0xffffffff), E_NOTIMPL);
            features::flush_zones_cache();
            assert_eq!(crate::teb::last_error(), 0x7123);
            crate::teb::set_last_error(saved);
        }
    }
}
