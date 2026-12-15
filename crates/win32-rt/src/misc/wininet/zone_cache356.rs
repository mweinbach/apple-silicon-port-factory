//! Process-global WinINet URLMON security/zone manager cache and `UrlZonesDetach`.
//!
//! Retail x64 `wininet.dll` 11.00.14393.479:
//! - `UrlZonesDetach` (RVA `0x148940`, `void(void)`): releases and clears cached
//!   `IInternetSecurityManager` (`0x25cba0`) and `IInternetZoneManager` (`0x25cb98`)
//!   and resets initialization state (`0x25cb90`).
//! - Lazy init (`0xa367c`): creates both managers through `urlmon.dll`
//!   `CoInternetCreateSecurityManager` and `CoInternetCreateZoneManager`.
//! - Live consumers:
//!   - Cookie evaluation (`0x2059c`): `MapUrlToZone` (`0x207d0`, slot 5) and
//!     `GetZoneActionPolicy(zone, 0x1a10, ...)` (`0x2076c`/`0x206e4`, slot 7).
//!   - `PrivacyGetZonePreferenceW` (`0x97080` -> `0xe130`): reads `0x1a10` via slot 7.
//!   - Guest URLMON policy is read-only; preferences remain process-local.
//!
//! Ownership is private to this module (`Arc<OwnedManager>`). No mutex is held
//! across COM factory creation, vtable invocation, or `IUnknown::Release`.

use crate::misc::urlmon::{CoInternetCreateSecurityManager, CoInternetCreateZoneManager};
use crate::strings;
use crate::thread::defer_lock;
use crate::types::{E_FAIL, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

pub(in crate::misc::wininet) const URLZONE_LOCAL_MACHINE: u32 = 0;
pub(in crate::misc::wininet) const URLZONE_INTRANET: u32 = 1;
pub(in crate::misc::wininet) const URLZONE_TRUSTED: u32 = 2;
pub(in crate::misc::wininet) const URLZONE_INTERNET: u32 = 3;
pub(in crate::misc::wininet) const URLZONE_UNTRUSTED: u32 = 4;
const URLZONE_INVALID: u32 = u32::MAX;

const URLACTION_COOKIES_ENABLED: u32 = 0x1a10;
const URLZONEREG_DEFAULT: u32 = 0;

pub(in crate::misc::wininet) const URLPOLICY_ALLOW: u32 = 0;
pub(in crate::misc::wininet) const URLPOLICY_QUERY: u32 = 1;
pub(in crate::misc::wininet) const URLPOLICY_DISALLOW: u32 = 3;

const SLOT_QUERY_INTERFACE: usize = 0;
const SLOT_ADD_REF: usize = 1;
const SLOT_RELEASE: usize = 2;
const SLOT_MAP_URL_TO_ZONE: usize = 5;
const SLOT_GET_ZONE_ACTION_POLICY: usize = 7;

type CreateManagerFn = unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, u32) -> HRESULT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::misc::wininet) enum ZoneCookiePolicy {
    /// `URLACTION_COOKIES_ENABLED` returned `URLPOLICY_ALLOW` (0).
    Allow,
    /// `URLACTION_COOKIES_ENABLED` returned `URLPOLICY_QUERY` (1), or the zone has no
    /// explicit `1A10` policy (`E_FAIL`) so WinINet privacy preferences govern.
    Query,
    /// `URLACTION_COOKIES_ENABLED` returned `URLPOLICY_DISALLOW` (3 / other), or the
    /// URLMON zone manager could not be initialized (fail closed like retail `0x206e4`).
    Disallow,
}

unsafe fn read_slot(obj: *mut c_void, slot: usize) -> Option<usize> {
    crate::misc::combase::interface::method(obj, slot).ok()
}

/// Private refcounted ownership of a validated COM manager interface.
struct OwnedManager(*mut c_void);

unsafe impl Send for OwnedManager {}
unsafe impl Sync for OwnedManager {}

impl OwnedManager {
    unsafe fn from_raw_checked(ptr: *mut c_void) -> Option<Self> {
        read_slot(ptr, SLOT_RELEASE)?;
        Some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedManager {
    fn drop(&mut self) {
        unsafe {
            if let Some(release) = read_slot(self.0, SLOT_RELEASE) {
                let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn create_manager(
    factory: CreateManagerFn,
    required_slots: &[usize],
) -> Option<Arc<OwnedManager>> {
    let mut raw: *mut c_void = null_mut();
    let hr = factory(null_mut(), &mut raw, 0);
    if hr < 0 {
        return None;
    }
    // Wrap immediately when releasable so non-S_OK or missing-slot rejection
    // still releases the factory's COM reference outside any lock.
    let owned = OwnedManager::from_raw_checked(raw)?;
    if hr != S_OK {
        return None;
    }
    for &slot in required_slots {
        read_slot(owned.as_ptr(), slot)?;
    }
    Some(Arc::new(owned))
}

struct CacheState {
    initialized: bool,
    generation: u64,
    security_mgr: Option<Arc<OwnedManager>>,
    zone_mgr: Option<Arc<OwnedManager>>,
}

struct ZoneCache {
    state: Mutex<CacheState>,
    create_security: CreateManagerFn,
    create_zone: CreateManagerFn,
}

impl ZoneCache {
    const fn new(create_security: CreateManagerFn, create_zone: CreateManagerFn) -> Self {
        Self {
            state: Mutex::new(CacheState {
                initialized: false,
                generation: 0,
                security_mgr: None,
                zone_mgr: None,
            }),
            create_security,
            create_zone,
        }
    }

    fn detach(&self) {
        let saved = crate::teb::last_error();
        let (sec, zone) = {
            let mut state = defer_lock(&self.state);
            state.initialized = false;
            state.generation = state.generation.wrapping_add(1);
            (state.security_mgr.take(), state.zone_mgr.take())
        };
        // Release outside the lock in retail order (security manager then zone manager).
        drop(sec);
        drop(zone);
        crate::teb::set_last_error(saved);
    }

    unsafe fn ensure_managers(&self) -> (Option<Arc<OwnedManager>>, Option<Arc<OwnedManager>>) {
        let epoch = {
            let state = defer_lock(&self.state);
            if state.initialized {
                return (state.security_mgr.clone(), state.zone_mgr.clone());
            }
            state.generation
        };

        // Construct both COM managers completely outside any lock.
        let created_sec = create_manager(
            self.create_security,
            &[
                SLOT_QUERY_INTERFACE,
                SLOT_ADD_REF,
                SLOT_RELEASE,
                SLOT_MAP_URL_TO_ZONE,
            ],
        );
        let created_zone = if created_sec.is_some() {
            create_manager(
                self.create_zone,
                &[
                    SLOT_QUERY_INTERFACE,
                    SLOT_ADD_REF,
                    SLOT_RELEASE,
                    SLOT_GET_ZONE_ACTION_POLICY,
                ],
            )
        } else {
            None
        };

        // Retail 0xa367c succeeds only when both managers are available.
        // Drop any partial manager outside the lock.
        let (pair_sec, pair_zone) = match (created_sec, created_zone) {
            (Some(sec), Some(zone)) => (Some(sec), Some(zone)),
            (sec, zone) => {
                drop(sec);
                drop(zone);
                (None, None)
            }
        };

        let (result, discard_sec, discard_zone) = {
            let mut state = defer_lock(&self.state);
            if state.generation != epoch {
                // UrlZonesDetach raced with initialization: leave the cache detached
                // and let this in-flight caller drop its temporary references when done.
                ((pair_sec, pair_zone), None, None)
            } else if state.initialized {
                // Another thread won initialization; reuse the cached pair and drop ours.
                (
                    (state.security_mgr.clone(), state.zone_mgr.clone()),
                    pair_sec,
                    pair_zone,
                )
            } else {
                state.initialized = true;
                state.security_mgr = pair_sec.clone();
                state.zone_mgr = pair_zone.clone();
                ((pair_sec, pair_zone), None, None)
            }
        };

        drop(discard_sec);
        drop(discard_zone);
        result
    }

    unsafe fn security_manager(&self) -> Option<Arc<OwnedManager>> {
        let (sec, zone) = self.ensure_managers();
        drop(zone);
        sec
    }

    unsafe fn zone_manager(&self) -> Option<Arc<OwnedManager>> {
        let (sec, zone) = self.ensure_managers();
        drop(sec);
        zone
    }

    unsafe fn map_url_to_zone(&self, url: &str) -> Result<u32, HRESULT> {
        let saved = crate::teb::last_error();
        let result = match self.security_manager() {
            Some(mgr) => {
                let wide = strings::to_wide_z(url);
                let mut zone = URLZONE_UNTRUSTED;
                let hr = match read_slot(mgr.as_ptr(), SLOT_MAP_URL_TO_ZONE) {
                    Some(method) => crate::call_guest8(
                        method,
                        mgr.as_ptr() as u64,
                        wide.as_ptr() as u64,
                        (&raw mut zone) as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT,
                    None => E_POINTER,
                };
                if hr >= 0 && zone != URLZONE_INVALID {
                    Ok(zone)
                } else if hr < 0 {
                    Err(hr)
                } else {
                    Err(E_FAIL)
                }
            }
            None => Err(E_FAIL),
        };
        crate::teb::set_last_error(saved);
        result
    }

    unsafe fn get_zone_action_policy(&self, zone: u32) -> Option<Result<u32, HRESULT>> {
        let saved = crate::teb::last_error();
        let result = self.zone_manager().map(|mgr| {
            let mut policy = URLPOLICY_DISALLOW;
            let hr = match read_slot(mgr.as_ptr(), SLOT_GET_ZONE_ACTION_POLICY) {
                Some(method) => crate::call_guest8(
                    method,
                    mgr.as_ptr() as u64,
                    zone as u64,
                    URLACTION_COOKIES_ENABLED as u64,
                    (&raw mut policy).cast::<u8>() as u64,
                    size_of::<u32>() as u64,
                    URLZONEREG_DEFAULT as u64,
                    0,
                    0,
                ) as HRESULT,
                None => E_POINTER,
            };
            if hr >= 0 {
                Ok(policy)
            } else {
                Err(hr)
            }
        });
        crate::teb::set_last_error(saved);
        result
    }

    unsafe fn zone_cookie_policy(&self, zone: u32) -> ZoneCookiePolicy {
        let saved = crate::teb::last_error();
        // Retail 0x206e4 and 0x20648 compare the entire DWORD, not just
        // the low permission bits. Unknown nonzero values reject the cookie.
        let result = match self.get_zone_action_policy(zone) {
            Some(Ok(URLPOLICY_ALLOW)) => ZoneCookiePolicy::Allow,
            Some(Ok(URLPOLICY_QUERY)) => ZoneCookiePolicy::Query,
            Some(Err(E_FAIL)) if crate::misc::urlmon::cookie_policy_absent(zone) => {
                ZoneCookiePolicy::Query
            }
            _ => ZoneCookiePolicy::Disallow,
        };
        crate::teb::set_last_error(saved);
        result
    }

    unsafe fn is_zone_cookies_blocked(&self, zone: u32) -> bool {
        self.zone_cookie_policy(zone) == ZoneCookiePolicy::Disallow
    }
}

static ZONE_CACHE: ZoneCache =
    ZoneCache::new(CoInternetCreateSecurityManager, CoInternetCreateZoneManager);

pub(in crate::misc::wininet) unsafe fn map_url_to_zone(url: &str) -> Result<u32, HRESULT> {
    ZONE_CACHE.map_url_to_zone(url)
}

pub(in crate::misc::wininet) unsafe fn zone_cookie_policy(zone: u32) -> ZoneCookiePolicy {
    ZONE_CACHE.zone_cookie_policy(zone)
}

pub(in crate::misc::wininet) unsafe fn is_zone_cookies_blocked(zone: u32) -> bool {
    ZONE_CACHE.is_zone_cookies_blocked(zone)
}

/// Retail `wininet.dll` 11.00.14393.479 RVA `0x148940`: `VOID WINAPI UrlZonesDetach(VOID)`.
/// Releases and clears cached URLMON security and zone managers without clearing
/// guest privacy preferences or cookies.
pub unsafe extern "win64" fn UrlZonesDetach() {
    ZONE_CACHE.detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteKeyValueW, RegDeleteKeyW, RegSetKeyValueW};
    use crate::com::{
        com_add_ref, com_call_add_ref, com_call_release, register_vtable_once, ComObj, Guid,
    };
    use crate::misc::wininet::{
        InternetGetCookieExA, InternetSetCookieExA, InternetSetOptionA, PrivacyGetZonePreferenceW,
        PrivacySetZonePreferenceW,
    };
    use crate::types::{err, E_INVALIDARG, E_NOTIMPL, HANDLE, LPCWSTR, S_FALSE, TRUE};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::OnceLock;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const REG_DWORD: u32 = 4;
    const ZONE3_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones\3";
    const TRUSTED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\ZoneMap\Domains\z356-trusted.invalid";
    const BLOCKED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\ZoneMap\Domains\z356-blocked.invalid";

    static LIVE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct LiveCleanup;
    impl Drop for LiveCleanup {
        fn drop(&mut self) {
            unsafe {
                let zone3 = strings::to_wide_z(ZONE3_KEY);
                let action = strings::to_wide_z("1A10");
                let trusted = strings::to_wide_z(TRUSTED_KEY);
                let blocked = strings::to_wide_z(BLOCKED_KEY);
                let https = strings::to_wide_z("https");
                let _ = RegDeleteKeyValueW(HKCU, zone3.as_ptr(), action.as_ptr());
                let _ = RegDeleteKeyValueW(HKCU, trusted.as_ptr(), https.as_ptr());
                let _ = RegDeleteKeyW(HKCU, trusted.as_ptr());
                let _ = RegDeleteKeyValueW(HKCU, blocked.as_ptr(), https.as_ptr());
                let _ = RegDeleteKeyW(HKCU, blocked.as_ptr());
                let _ = InternetSetOptionA(0, 42, null(), 0);
                let _ = PrivacySetZonePreferenceW(3, 0, 3, null());
                UrlZonesDetach();
            }
        }
    }

    unsafe fn set_reg_dword(subkey: &str, value_name: &str, data: u32) {
        let key = strings::to_wide_z(subkey);
        let name = strings::to_wide_z(value_name);
        let bytes = data.to_le_bytes();
        assert_eq!(
            RegSetKeyValueW(
                HKCU,
                key.as_ptr(),
                name.as_ptr(),
                REG_DWORD,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
            ),
            0
        );
    }

    unsafe fn cached_raw_ptrs() -> (Option<*mut c_void>, Option<*mut c_void>) {
        let state = defer_lock(&ZONE_CACHE.state);
        (
            state.security_mgr.as_ref().map(|m| m.as_ptr()),
            state.zone_mgr.as_ref().map(|m| m.as_ptr()),
        )
    }

    #[test]
    fn detach_releases_actual_urlmon_managers_and_reinitializes() {
        let _guard = LIVE_TEST_LOCK.lock().unwrap();
        let _cleanup = LiveCleanup;
        unsafe {
            crate::teb::set_last_error(611);
            UrlZonesDetach();
            assert_eq!(crate::teb::last_error(), 611);
            assert_eq!(cached_raw_ptrs(), (None, None));

            let mut template = u32::MAX;
            assert_eq!(
                PrivacyGetZonePreferenceW(3, 0, &mut template, null_mut(), null_mut()),
                0
            );
            assert_eq!(template, 3);

            let (sec1, zone1) = cached_raw_ptrs();
            let sec1 = sec1.expect("real URLMON security manager must be cached");
            let zone1 = zone1.expect("real URLMON zone manager must be cached");
            assert_ne!(sec1, zone1);

            // Take test-owned extra references before detaching.
            assert_eq!(com_call_add_ref(sec1), 2);
            assert_eq!(com_call_add_ref(zone1), 2);

            crate::teb::set_last_error(733);
            UrlZonesDetach();
            assert_eq!(crate::teb::last_error(), 733);
            assert_eq!(cached_raw_ptrs(), (None, None));

            // If UrlZonesDetach truly invoked IUnknown::Release on both cached
            // URLMON managers, releasing our extra refs must drop both to 0.
            assert_eq!(com_call_release(sec1), 0);
            assert_eq!(com_call_release(zone1), 0);

            // Subsequent consumer call reinitializes fresh live URLMON managers.
            let url = c"https://reinit356.invalid/".as_ptr().cast();
            assert_eq!(
                InternetSetCookieExA(url, null(), c"a=1".as_ptr().cast(), 0, 0),
                1
            );
            let (sec2, zone2) = cached_raw_ptrs();
            let sec2 = sec2.expect("security manager must reinitialize after detach");
            let zone2 = zone2.expect("zone manager must reinitialize after detach");
            assert_eq!(com_call_add_ref(sec2), 2);
            assert_eq!(com_call_release(sec2), 1);
            assert_eq!(com_call_add_ref(zone2), 2);
            assert_eq!(com_call_release(zone2), 1);
        }
    }

    #[test]
    fn live_urlmon_policy_and_zone_mapping_apply_before_and_after_detach() {
        let _guard = LIVE_TEST_LOCK.lock().unwrap();
        let _cleanup = LiveCleanup;
        unsafe {
            UrlZonesDetach();
            let custom = strings::to_wide_z("IE6-P3PSettings/V1: /FIN=a/ nopolicy=a /=r/");
            assert_eq!(PrivacySetZonePreferenceW(3, 0, 100, custom.as_ptr()), 0);

            set_reg_dword(TRUSTED_KEY, "https", URLZONE_TRUSTED);
            set_reg_dword(BLOCKED_KEY, "https", URLZONE_UNTRUSTED);
            set_reg_dword(ZONE3_KEY, "1A10", URLPOLICY_DISALLOW);

            let mut template = u32::MAX;
            assert_eq!(
                PrivacyGetZonePreferenceW(3, 0, &mut template, null_mut(), null_mut()),
                0
            );
            assert_eq!(template, 0);

            let inet_url = c"https://z356-live.invalid/".as_ptr().cast();
            let trusted_url = c"https://z356-trusted.invalid/".as_ptr().cast();
            let blocked_url = c"https://z356-blocked.invalid/".as_ptr().cast();

            assert_eq!(
                InternetSetCookieExA(inet_url, null(), c"k=1".as_ptr().cast(), 0, 0),
                5
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                InternetSetCookieExA(blocked_url, null(), c"b=1".as_ptr().cast(), 0, 0),
                5
            );
            assert_eq!(
                InternetSetCookieExA(trusted_url, null(), c"t=1".as_ptr().cast(), 0, 0),
                1
            );

            // Detach cached managers, switch zone 3 1A10 to ALLOW, verify reinit picks it up.
            UrlZonesDetach();
            set_reg_dword(ZONE3_KEY, "1A10", URLPOLICY_ALLOW);
            assert_eq!(
                InternetSetCookieExA(inet_url, null(), c"third=1".as_ptr().cast(), 0x10, 0),
                1
            );
            let mut out = [0u8; 64];
            let mut len = out.len() as u32;
            assert_eq!(
                InternetGetCookieExA(
                    inet_url,
                    null(),
                    out.as_mut_ptr(),
                    &mut len,
                    0x10,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(strings::read_ansi_z(out.as_ptr(), out.len()), "third=1");

            // Remove 1A10 and detach: guest custom preference must still be preserved.
            let zone3 = strings::to_wide_z(ZONE3_KEY);
            let action = strings::to_wide_z("1A10");
            assert_eq!(RegDeleteKeyValueW(HKCU, zone3.as_ptr(), action.as_ptr()), 0);
            UrlZonesDetach();

            let mut text_buf = [0u16; 128];
            let mut text_len = text_buf.len() as u32;
            assert_eq!(
                PrivacyGetZonePreferenceW(
                    3,
                    0,
                    &mut template,
                    text_buf.as_mut_ptr(),
                    &mut text_len
                ),
                0
            );
            assert_eq!(template, 100);
            assert_eq!(
                strings::read_wide_z(text_buf.as_ptr(), text_buf.len()),
                "IE6-P3PSettings/V1: /FIN=a/ nopolicy=a /=r/"
            );
            assert_eq!(
                InternetSetCookieExA(
                    inet_url,
                    null(),
                    c"ok=1".as_ptr().cast(),
                    0x40,
                    c"CP=\"FIN\"".as_ptr() as usize,
                ),
                1
            );
            assert_eq!(
                InternetSetCookieExA(
                    inet_url,
                    null(),
                    c"no=1".as_ptr().cast(),
                    0x40,
                    c"CP=\"CON\"".as_ptr() as usize,
                ),
                5
            );
        }
    }

    // ---- Tracked COM manager tests for release order, reentrancy, slots & concurrency ----

    static MOCK_LOCK: Mutex<()> = Mutex::new(());
    static MOCK_SEC_CREATED: AtomicUsize = AtomicUsize::new(0);
    static MOCK_SEC_RELEASED: AtomicUsize = AtomicUsize::new(0);
    static MOCK_ZONE_CREATED: AtomicUsize = AtomicUsize::new(0);
    static MOCK_ZONE_RELEASED: AtomicUsize = AtomicUsize::new(0);
    static MOCK_RELEASE_SEQ: AtomicUsize = AtomicUsize::new(0);
    static MOCK_SEC_RELEASE_ORD: AtomicUsize = AtomicUsize::new(0);
    static MOCK_ZONE_RELEASE_ORD: AtomicUsize = AtomicUsize::new(0);
    static MOCK_MAP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static MOCK_GET_POLICY_CALLS: AtomicUsize = AtomicUsize::new(0);
    static MOCK_POLICY_VALUE: AtomicU32 = AtomicU32::new(URLPOLICY_QUERY);
    static MOCK_POLICY_HR: AtomicU32 = AtomicU32::new(0);
    static MOCK_FAIL_CREATE_SEC: AtomicBool = AtomicBool::new(false);
    static MOCK_FAIL_CREATE_ZONE: AtomicBool = AtomicBool::new(false);
    static MOCK_REENTRANT_DETACH: AtomicBool = AtomicBool::new(false);
    static MOCK_ACTIVE_CACHE: AtomicUsize = AtomicUsize::new(0);

    fn reset_mock_counters() {
        MOCK_SEC_CREATED.store(0, Ordering::SeqCst);
        MOCK_SEC_RELEASED.store(0, Ordering::SeqCst);
        MOCK_ZONE_CREATED.store(0, Ordering::SeqCst);
        MOCK_ZONE_RELEASED.store(0, Ordering::SeqCst);
        MOCK_RELEASE_SEQ.store(0, Ordering::SeqCst);
        MOCK_SEC_RELEASE_ORD.store(0, Ordering::SeqCst);
        MOCK_ZONE_RELEASE_ORD.store(0, Ordering::SeqCst);
        MOCK_MAP_CALLS.store(0, Ordering::SeqCst);
        MOCK_GET_POLICY_CALLS.store(0, Ordering::SeqCst);
        MOCK_POLICY_VALUE.store(URLPOLICY_QUERY, Ordering::SeqCst);
        MOCK_POLICY_HR.store(S_OK as u32, Ordering::SeqCst);
        MOCK_FAIL_CREATE_SEC.store(false, Ordering::SeqCst);
        MOCK_FAIL_CREATE_ZONE.store(false, Ordering::SeqCst);
        MOCK_REENTRANT_DETACH.store(false, Ordering::SeqCst);
        MOCK_ACTIVE_CACHE.store(0, Ordering::SeqCst);
    }

    fn trigger_reentrant_detach() {
        if MOCK_REENTRANT_DETACH.swap(false, Ordering::SeqCst) {
            let ptr = MOCK_ACTIVE_CACHE.load(Ordering::SeqCst) as *const ZoneCache;
            if !ptr.is_null() {
                unsafe { (*ptr).detach() };
            }
        }
    }

    unsafe extern "win64" fn mock_qi(
        _this: *mut ComObj<bool>,
        _iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_release(this: *mut ComObj<bool>) -> u32 {
        let is_sec = *ComObj::inner(this);
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let ord = MOCK_RELEASE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
            if is_sec {
                MOCK_SEC_RELEASED.fetch_add(1, Ordering::SeqCst);
                MOCK_SEC_RELEASE_ORD.store(ord, Ordering::SeqCst);
            } else {
                MOCK_ZONE_RELEASED.fetch_add(1, Ordering::SeqCst);
                MOCK_ZONE_RELEASE_ORD.store(ord, Ordering::SeqCst);
            }
            drop(Box::from_raw(this));
            trigger_reentrant_detach();
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_stub_slot(_this: *mut ComObj<bool>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_map_url(
        _this: *mut ComObj<bool>,
        _url: LPCWSTR,
        out: *mut u32,
        _flags: u32,
    ) -> HRESULT {
        MOCK_MAP_CALLS.fetch_add(1, Ordering::SeqCst);
        trigger_reentrant_detach();
        if out.is_null() {
            return E_INVALIDARG;
        }
        out.write_unaligned(URLZONE_TRUSTED);
        S_OK
    }

    unsafe extern "win64" fn mock_get_policy(
        _this: *mut ComObj<bool>,
        _zone: u32,
        action: u32,
        out: *mut u8,
        len: u32,
        hive: u32,
    ) -> HRESULT {
        MOCK_GET_POLICY_CALLS.fetch_add(1, Ordering::SeqCst);
        trigger_reentrant_detach();
        assert_eq!(action, URLACTION_COOKIES_ENABLED);
        assert_eq!(len, 4);
        assert_eq!(hive, URLZONEREG_DEFAULT);
        let hr = MOCK_POLICY_HR.load(Ordering::SeqCst) as HRESULT;
        if hr < 0 {
            return hr;
        }
        out.cast::<u32>()
            .write_unaligned(MOCK_POLICY_VALUE.load(Ordering::SeqCst));
        S_OK
    }

    unsafe extern "win64" fn mock_create_sec(
        _sp: *mut c_void,
        out: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        if MOCK_FAIL_CREATE_SEC.load(Ordering::SeqCst) {
            return E_FAIL;
        }
        static VT: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<bool> as *const () as usize,
                mock_release as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_map_url as *const () as usize,
            ]
        });
        MOCK_SEC_CREATED.fetch_add(1, Ordering::SeqCst);
        out.write_unaligned(ComObj::new(table, true).cast());
        S_OK
    }

    unsafe extern "win64" fn mock_create_zone(
        _sp: *mut c_void,
        out: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        if MOCK_FAIL_CREATE_ZONE.load(Ordering::SeqCst) {
            return E_FAIL;
        }
        static VT: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<bool> as *const () as usize,
                mock_release as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_get_policy as *const () as usize,
            ]
        });
        MOCK_ZONE_CREATED.fetch_add(1, Ordering::SeqCst);
        out.write_unaligned(ComObj::new(table, false).cast());
        S_OK
    }

    unsafe extern "win64" fn bad_missing_slot_sec(
        _sp: *mut c_void,
        out: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        static VT: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<bool> as *const () as usize,
                mock_release as *const () as usize,
                mock_stub_slot as *const () as usize,
                mock_stub_slot as *const () as usize,
                0, // null MapUrlToZone slot must be rejected and released
            ]
        });
        MOCK_SEC_CREATED.fetch_add(1, Ordering::SeqCst);
        out.write_unaligned(ComObj::new(table, true).cast());
        S_OK
    }

    unsafe extern "win64" fn bad_s_false_sec(
        _sp: *mut c_void,
        out: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        let _ = mock_create_sec(_sp, out, _reserved);
        S_FALSE
    }

    unsafe extern "win64" fn bad_null_sec(
        _sp: *mut c_void,
        out: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        out.write_unaligned(null_mut());
        S_OK
    }

    #[test]
    fn tracked_managers_verify_release_order_reentrancy_and_slot_validation() {
        let _guard = MOCK_LOCK.lock().unwrap();
        reset_mock_counters();
        unsafe {
            let cache = ZoneCache::new(mock_create_sec, mock_create_zone);
            MOCK_ACTIVE_CACHE.store(&raw const cache as usize, Ordering::SeqCst);

            // First call initializes both managers once; subsequent calls reuse them.
            assert_eq!(
                cache.map_url_to_zone("https://mock.invalid/"),
                Ok(URLZONE_TRUSTED)
            );
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Query);
            assert_eq!(MOCK_MAP_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_GET_POLICY_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_ZONE_CREATED.load(Ordering::SeqCst)
                ),
                (1, 1)
            );
            assert_eq!(
                (
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst),
                    MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
                ),
                (0, 0)
            );

            MOCK_POLICY_VALUE.store(URLPOLICY_DISALLOW, Ordering::SeqCst);
            assert!(cache.is_zone_cookies_blocked(3));
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Disallow);

            // Detach releases security manager first, then zone manager.
            cache.detach();
            assert_eq!(
                (
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst),
                    MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
                ),
                (1, 1)
            );
            assert!(
                MOCK_SEC_RELEASE_ORD.load(Ordering::SeqCst)
                    < MOCK_ZONE_RELEASE_ORD.load(Ordering::SeqCst)
            );

            // Reentrant detach during MapUrlToZone must not deadlock or leak.
            MOCK_REENTRANT_DETACH.store(true, Ordering::SeqCst);
            assert_eq!(
                cache.map_url_to_zone("https://mock.invalid/"),
                Ok(URLZONE_TRUSTED)
            );
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_ZONE_CREATED.load(Ordering::SeqCst)
                ),
                (2, 2)
            );
            assert_eq!(
                (
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst),
                    MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
                ),
                (2, 2)
            );

            // Reentrant detach during Release must not deadlock or double-release.
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Disallow);
            MOCK_REENTRANT_DETACH.store(true, Ordering::SeqCst);
            cache.detach();
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_ZONE_CREATED.load(Ordering::SeqCst)
                ),
                (3, 3)
            );
            assert_eq!(
                (
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst),
                    MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
                ),
                (3, 3)
            );

            // Partial creation failure releases security manager and stays failed until detach.
            MOCK_FAIL_CREATE_ZONE.store(true, Ordering::SeqCst);
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Disallow);
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst)
                ),
                (4, 4)
            );
            MOCK_FAIL_CREATE_ZONE.store(false, Ordering::SeqCst);
            // Still marked initialized-failed until UrlZonesDetach resets it.
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Disallow);
            assert_eq!(MOCK_SEC_CREATED.load(Ordering::SeqCst), 4);
            cache.detach();
            MOCK_POLICY_VALUE.store(URLPOLICY_ALLOW, Ordering::SeqCst);
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Allow);
            assert_eq!(MOCK_SEC_CREATED.load(Ordering::SeqCst), 5);
            cache.detach();
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst)
                ),
                (5, 5)
            );
            assert_eq!(
                (
                    MOCK_ZONE_CREATED.load(Ordering::SeqCst),
                    MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
                ),
                (4, 4)
            );

            // Missing required slot or S_FALSE must reject and release without leaking.
            let bad_slot_cache = ZoneCache::new(bad_missing_slot_sec, mock_create_zone);
            assert_eq!(
                bad_slot_cache.map_url_to_zone("https://bad.invalid/"),
                Err(E_FAIL)
            );
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst)
                ),
                (6, 6)
            );

            let bad_hr_cache = ZoneCache::new(bad_s_false_sec, mock_create_zone);
            assert_eq!(
                bad_hr_cache.map_url_to_zone("https://bad.invalid/"),
                Err(E_FAIL)
            );
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst)
                ),
                (7, 7)
            );

            let bad_null_cache = ZoneCache::new(bad_null_sec, mock_create_zone);
            assert_eq!(
                bad_null_cache.map_url_to_zone("https://bad.invalid/"),
                Err(E_FAIL)
            );
            assert_eq!(
                (
                    MOCK_SEC_CREATED.load(Ordering::SeqCst),
                    MOCK_SEC_RELEASED.load(Ordering::SeqCst)
                ),
                (7, 7)
            );

            // Absent policy (E_FAIL) yields Query; invalid zone (E_INVALIDARG) fails closed.
            MOCK_POLICY_HR.store(E_FAIL as u32, Ordering::SeqCst);
            assert_eq!(cache.zone_cookie_policy(3), ZoneCookiePolicy::Query);
            MOCK_POLICY_HR.store(E_INVALIDARG as u32, Ordering::SeqCst);
            assert_eq!(cache.zone_cookie_policy(99), ZoneCookiePolicy::Disallow);
            cache.detach();
            assert_eq!(
                MOCK_SEC_CREATED.load(Ordering::SeqCst),
                MOCK_SEC_RELEASED.load(Ordering::SeqCst)
            );
            assert_eq!(
                MOCK_ZONE_CREATED.load(Ordering::SeqCst),
                MOCK_ZONE_RELEASED.load(Ordering::SeqCst)
            );
            MOCK_ACTIVE_CACHE.store(0, Ordering::SeqCst);
        }
    }

    #[test]
    fn concurrent_consumers_and_detach_are_thread_safe_and_leak_free() {
        let _guard = MOCK_LOCK.lock().unwrap();
        reset_mock_counters();
        let cache = Arc::new(ZoneCache::new(mock_create_sec, mock_create_zone));
        let mut threads = Vec::new();
        for tid in 0..4usize {
            let c = Arc::clone(&cache);
            threads.push(std::thread::spawn(move || unsafe {
                for step in 0..64usize {
                    if (step + tid) % 7 == 0 {
                        c.detach();
                    } else if step % 3 == 0 {
                        assert_eq!(
                            c.map_url_to_zone("https://mt.invalid/"),
                            Ok(URLZONE_TRUSTED)
                        );
                    } else if step % 3 == 1 {
                        let _ = c.zone_cookie_policy(3);
                    } else {
                        let _ = c.is_zone_cookies_blocked(3);
                    }
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        cache.detach();
        let sec_created = MOCK_SEC_CREATED.load(Ordering::SeqCst);
        let zone_created = MOCK_ZONE_CREATED.load(Ordering::SeqCst);
        assert!(sec_created > 0 && zone_created > 0);
        assert_eq!(sec_created, MOCK_SEC_RELEASED.load(Ordering::SeqCst));
        assert_eq!(zone_created, MOCK_ZONE_RELEASED.load(Ordering::SeqCst));
    }
}
