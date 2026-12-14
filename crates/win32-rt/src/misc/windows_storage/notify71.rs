//! Verified `windows.storage.dll` container-settings change-notification and
//! library-item shell-notification exports:
//! - `RegisterChangeNotifications` (Wine ord `#10`, Win11 ord `#60`, RVA `0x4b1ee0` -> `0x4b1e00`)
//! - `UnregisterChangeNotifications` (Wine ord `#11`, Win11 ord `#73`, RVA `0x4b2290` -> `0x4b21c0`)
//! - `SendNotificationsForLibraryItem` (Wine named-only `-`, Win11 ord `#575`, RVA `0x2029a0`)
//!
//! Static read-only ABI evidence (retail x64 `windows.storage.dll`, ImageBase `0x180000000`):
//! - `0x1804b1ee0` (`?RegisterChangeNotifications@@YAJPEBGP6AJ0QEAXKPEAE@Z@Z`) jumps to
//!   `0x1804b1e00` (`IContainerSettingsProvider::RegisterChangeNotification`): rejects null
//!   callback with `E_INVALIDARG` (`0x80070057`), performs exact UTF-16 lookup in
//!   `IContainerSettingsProvider::GetSettingsProviderMap()` (`0x1801d7268`), returns
//!   `E_NOTIMPL` (`0x80004001`) for unknown providers, and for the sole registered provider
//!   `"KnownFoldersSettingsProvider"` (`0x1801d6f94`, `0x1801d7034`) invokes
//!   `KnownFoldersSettingsProvider::StartChangeNotification` (`0x1804b1fa0`).
//! - `0x1804b1fa0` queries the current user SID (`0x180161684`: `OpenThreadToken` fallback to
//!   `OpenProcessToken(TOKEN_QUERY)` -> `GetTokenInformation(TokenUser)` -> `CopySid`),
//!   formats `<SID>\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders`
//!   under `HKEY_USERS` (`0x80000003`), opens/creates it via `RegCreateKeyExW(..., KEY_NOTIFY)`,
//!   and arms non-recursive `RegNotifyChangeKeyValue(..., FALSE, 0x10000005, hEvent, TRUE)`.
//!   On registry mutation, `0x1804b1450` -> `0x1804b18c8` (`CallNotificationCallback`) copies
//!   the user SID (`LocalAlloc(LPTR)` + `CopySid`) and invokes the callback on a worker thread
//!   as `callback(L"KnownFoldersSettingsProvider", pUserSid, 0, NULL)`, then `LocalFree`s the SID.
//! - `0x1804b2290` (`?UnregisterChangeNotifications@@YAJPEBG@Z`) jumps to `0x1804b21c0`
//!   (`IContainerSettingsProvider::UnregisterChangeNotification`): returns `E_NOTIMPL` for
//!   unknown providers, clears the callback slot, calls `KnownFoldersSettingsProvider::StopChangeNotification`
//!   (`0x1804b21a0`), and returns `S_OK`.
//! - `0x1802029a0` (`SendNotificationsForLibraryItem`): `void WINAPI (DWORD flags, IShellItem *psi)`:
//!   calls `SHChangeNotify(0, SHCNF_FLUSH, NULL, NULL)`, resolves `GetRelatedItem<IIdentityName>`
//!   (`0x18014c8ec`, `BHID_SFObject` + `IID_IIdentityName` `{7d903fca-d6f9-4810-8332-946c0177e247}`,
//!   fallback to `psi->QI(IID_IShellItem)`), converts via `_ConvertToViewResultItem` (`0x180202b38`,
//!   `{50bc72da-9633-47cb-80ac-727661fb9b9f}`, fallback when `{6a9d9026-0e6e-464c-b000-42ecc07de673}`
//!   slot 4 fails or yields `0`) and `_ConvertToNavigationItem` (`0x18014fdb4`,
//!   `{51737562-4f12-4b7a-a3a0-6e9efe465e1e}`, fallback when slot 4 fails or yields `1`), walking
//!   ancestors via `BindUpToInterface` (`0x18014fefc`, `IParentAndItem` + `IShellItem::GetParent`),
//!   and invokes `_SendNotificationForLibraryItem` (`0x180202d68`): `SHGetIDListFromObject`, then
//!   if `(flags & 2) != 0` checks `IShellItem::GetAttributes(SFGAO_STREAM)` (`0x400000`) to emit
//!   `SHCNE_CREATE` (`0x2`) or `SHCNE_MKDIR` (`0x8`) with `SHCNF_IDLIST | SHCNF_FLUSH` (`0x1000`),
//!   else emits `SHCNE_UPDATEDIR` (`0x1000`) with `SHCNF_IDLIST | SHCNF_FLUSH | SHCNF_FLUSHNOWAIT`
//!   (`0x3000`). Secondary `SHILAliasTranslate` extended-event broadcast is omitted because no
//!   guest-local shell alias-translation table exists in `win32-rt`.

use crate::advapi32::{
    ConvertSidToStringSidW, CopySid, GetLengthSid, GetTokenInformation, OpenProcessToken,
    OpenThreadToken, RegCloseKey, RegCreateKeyExW, RegNotifyChangeKeyValue,
};
use crate::com::{guid, Guid, IID_IShellItem};
use crate::handles::{self, Event, KObject, WaitResult};
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree};
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::misc::combase::interface;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::{
    err, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, FALSE, HANDLE,
    HRESULT, INFINITE, LPCWSTR, LPWSTR, S_OK, TRUE,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
const KEY_NOTIFY: u32 = 0x0010;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER_CLASS: u32 = 1;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_TOKEN: u32 = 1008;
const LPTR: u32 = 0x0040;

/// Exact `dwNotifyFilter` passed by `wil::registry_watcher_t::create_common` (`0x180088a1a`):
/// `REG_NOTIFY_THREAD_AGNOSTIC | REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME`.
const REG_NOTIFY_FILTER: u32 = 0x1000_0005;

/// Bounded wide-string read cap for provider names.
const MAX_PROVIDER_NAME_CCH: usize = 32_768;
/// Maximum PIDL chain byte length accepted while walking `IParentAndItem`.
const MAX_PIDL_BYTES: usize = 0x10_0002;
/// Maximum parent-walk depth in `BindUpToInterface` to guard against cyclic COM items.
const MAX_PARENT_WALK: usize = 64;

/// Sole registered `IContainerSettingsProvider` name in `windows.storage.dll` (`0x1801d7034`).
const KNOWN_FOLDERS_PROVIDER: &str = "KnownFoldersSettingsProvider";
const KNOWN_FOLDERS_PROVIDER_W: &[u16] = &[
    b'K' as u16,
    b'n' as u16,
    b'o' as u16,
    b'w' as u16,
    b'n' as u16,
    b'F' as u16,
    b'o' as u16,
    b'l' as u16,
    b'd' as u16,
    b'e' as u16,
    b'r' as u16,
    b's' as u16,
    b'S' as u16,
    b'e' as u16,
    b't' as u16,
    b't' as u16,
    b'i' as u16,
    b'n' as u16,
    b'g' as u16,
    b's' as u16,
    b'P' as u16,
    b'r' as u16,
    b'o' as u16,
    b'v' as u16,
    b'i' as u16,
    b'd' as u16,
    b'e' as u16,
    b'r' as u16,
];

/// Registry subkey watched under `HKEY_USERS\<SID>\` (`0x1806b2100`).
const USER_SHELL_FOLDERS_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

// Verified GUIDs from `windows.storage.dll` `.rdata` for `SendNotificationsForLibraryItem`.
const BHID_SFOBJECT: Guid = guid("3981e224-f559-11d3-8e3a-00c04f6837d5");
const IID_IIDENTITY_NAME: Guid = guid("7d903fca-d6f9-4810-8332-946c0177e247");
const IID_IPARENT_AND_ITEM: Guid = guid("b3a4b685-b685-4805-99d9-5dead2873236");
const IID_VIEW_RESULT_CONVERTER: Guid = guid("50bc72da-9633-47cb-80ac-727661fb9b9f");
const IID_NAVIGATION_CONVERTER: Guid = guid("51737562-4f12-4b7a-a3a0-6e9efe465e1e");
const IID_LOCATION_TYPE_QUERY: Guid = guid("6a9d9026-0e6e-464c-b000-42ecc07de673");

const SFGAO_STREAM: u32 = 0x0040_0000;
const SLTIF_ITEM_CREATED: u32 = 0x0000_0002;
const SHCNE_CREATE: i32 = 0x0000_0002;
const SHCNE_MKDIR: i32 = 0x0000_0008;
const SHCNE_UPDATEDIR: i32 = 0x0000_1000;
const SHCNF_IDLIST: u32 = 0x0000;
const SHCNF_FLUSH: u32 = 0x1000;
const SHCNF_FLUSHNOWAIT: u32 = 0x2000;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Validated guest callback reference with PE module pinning
// ---------------------------------------------------------------------------

struct CallbackRef {
    address: usize,
    image: Option<usize>,
}

impl CallbackRef {
    fn retain(address: usize) -> Option<Self> {
        if address == 0 {
            return None;
        }
        let image = if crate::has_guest_dispatcher() {
            let loader = crate::try_loader()?;
            let base = loader.module_from_address(address)?;
            if !loader.is_guest_pe_code(address) || !loader.add_ref_module(base, false) {
                return None;
            }
            Some(base)
        } else {
            if !crate::kernel32::threadpool::valid_callback(address) {
                return None;
            }
            None
        };
        Some(Self { address, image })
    }

    #[inline]
    fn address(&self) -> usize {
        self.address
    }
}

impl Drop for CallbackRef {
    fn drop(&mut self) {
        if let Some(base) = self.image {
            if !crate::loader().free_library(base) {
                log::warn!("notify71: failed to release pinned callback module reference");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// KnownFoldersSettingsProvider change-notification watcher
// ---------------------------------------------------------------------------

#[derive(Default)]
struct WatcherLifetime {
    owner: Option<ThreadId>,
    stopping: bool,
    done: bool,
}

struct WatcherControl {
    stop_event: Arc<Event>,
    state: Mutex<WatcherLifetime>,
    done_cv: Condvar,
}

impl WatcherControl {
    fn new() -> Self {
        Self {
            stop_event: Arc::new(Event::new(true, false, None)),
            state: Mutex::new(WatcherLifetime::default()),
            done_cv: Condvar::new(),
        }
    }

    fn stop_and_wait(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.stopping = true;
        self.stop_event.set();
        if !st.done {
            if st.owner == Some(std::thread::current().id()) {
                // Avoid self-deadlock when UnregisterChangeNotifications is called from
                // inside the registered callback; future deliveries are already cancelled.
                return;
            }
            while !st.done {
                st = self.done_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

struct WatcherHandles {
    key: usize,
    event_handle: usize,
}

impl Drop for WatcherHandles {
    fn drop(&mut self) {
        if self.key != 0 {
            unsafe {
                let _ = RegCloseKey(self.key as HANDLE);
            }
        }
        if self.event_handle != 0 {
            handles::close(self.event_handle as HANDLE);
        }
    }
}

struct WatcherWorker {
    sid: Vec<u8>,
    control: Arc<WatcherControl>,
    reg_event: Arc<Event>,
    handles: WatcherHandles,
    callback: CallbackRef,
}

impl WatcherWorker {
    fn is_stopping(&self) -> bool {
        self.control
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stopping
    }

    fn deliver_once(&self) {
        let provider_w = to_wide_z(KNOWN_FOLDERS_PROVIDER);
        // The registration may have been made under impersonation. Deliver
        // the SID for the watched hive, not the worker's process token.
        let sid_bytes = &self.sid;
        let sid_ptr = unsafe { LocalAlloc(LPTR, sid_bytes.len()) };
        if sid_ptr.is_null() {
            return;
        }
        let copied = unsafe { CopySid(sid_bytes.len() as u32, sid_ptr.cast(), sid_bytes.as_ptr()) };
        if copied == FALSE {
            unsafe {
                let _ = LocalFree(sid_ptr);
            }
            return;
        }
        // No watcher, registration, or registry lock is held across the guest callback.
        unsafe {
            let _ = crate::call_guest8(
                self.callback.address(),
                provider_w.as_ptr() as u64,
                sid_ptr as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            let _ = LocalFree(sid_ptr);
        }
    }

    fn execute(self) -> u32 {
        // Wait for publisher gate before recording owner thread id.
        let already_stopping = {
            let mut st = self.control.state.lock().unwrap_or_else(|e| e.into_inner());
            st.owner = Some(std::thread::current().id());
            st.stopping
        };

        if !already_stopping {
            let events: [Arc<dyn KObject>; 2] =
                [self.control.stop_event.clone(), self.reg_event.clone()];
            loop {
                if self.is_stopping() {
                    break;
                }
                match handles::wait_for(&events, false, INFINITE, false) {
                    WaitResult::Object(0) => break,
                    WaitResult::Object(1) => {
                        if self.is_stopping() {
                            break;
                        }
                        // Re-arm one-shot RegNotifyChangeKeyValue before running the callback
                        // so subsequent mutations during callback execution are not missed.
                        let rearm_status = unsafe {
                            RegNotifyChangeKeyValue(
                                self.handles.key as HANDLE,
                                FALSE,
                                REG_NOTIFY_FILTER,
                                self.handles.event_handle as HANDLE,
                                TRUE,
                            )
                        };
                        self.deliver_once();
                        if rearm_status != err::ERROR_SUCCESS {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        }

        // Release registry key, event handle, and pinned guest module BEFORE signaling `done`.
        let control = self.control;
        drop(self.handles);
        drop(self.reg_event);
        drop(self.callback);

        let mut st = control.state.lock().unwrap_or_else(|e| e.into_inner());
        st.done = true;
        st.owner = None;
        control.done_cv.notify_all();
        0
    }
}

static KNOWN_FOLDERS_WATCHER: Mutex<Option<Arc<WatcherControl>>> = Mutex::new(None);

unsafe fn query_current_user_sid() -> Result<Vec<u8>, HRESULT> {
    let mut token: HANDLE = null_mut();
    if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, FALSE, &mut token) == FALSE {
        let code = last_error();
        if code != ERROR_NO_TOKEN {
            return Err(hresult_from_win32(code));
        }
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == FALSE {
            return Err(hresult_from_win32(last_error()));
        }
    }

    let mut need: u32 = 0;
    let ok = GetTokenInformation(token, TOKEN_USER_CLASS, null_mut(), 0, &mut need);
    let err_code = if ok == FALSE { last_error() } else { 0 };
    if (ok == FALSE && err_code != ERROR_INSUFFICIENT_BUFFER) || need < 16 || need > 4096 {
        let _ = CloseHandle(token);
        return Err(hresult_from_win32(if err_code != 0 {
            err_code
        } else {
            err::ERROR_INVALID_DATA
        }));
    }

    let mut buf = vec![0u8; need as usize];
    let ok2 = GetTokenInformation(token, TOKEN_USER_CLASS, buf.as_mut_ptr(), need, &mut need);
    let _ = CloseHandle(token);
    if ok2 == FALSE {
        return Err(hresult_from_win32(last_error()));
    }

    let psid = buf.as_ptr().cast::<*const u8>().read_unaligned();
    if psid.is_null() {
        return Err(E_FAIL);
    }
    let sid_len = GetLengthSid(psid) as usize;
    if sid_len == 0 || sid_len > buf.len() {
        return Err(E_FAIL);
    }
    let mut out = vec![0u8; sid_len];
    if CopySid(sid_len as u32, out.as_mut_ptr(), psid) == FALSE {
        return Err(hresult_from_win32(last_error()));
    }
    Ok(out)
}

unsafe fn sid_string_w(sid: &[u8]) -> Result<Vec<u16>, HRESULT> {
    let mut sid_str: LPWSTR = null_mut();
    if ConvertSidToStringSidW(sid.as_ptr(), &mut sid_str) == FALSE || sid_str.is_null() {
        return Err(hresult_from_win32(last_error()));
    }
    let units = shell32::checked_units::<u16>(sid_str, 512);
    let _ = LocalFree(sid_str.cast());
    let units = units.map_err(|_| E_FAIL)?;
    if units.is_empty() || units.len() == 512 {
        return Err(E_FAIL);
    }
    Ok(units)
}

unsafe fn lookup_provider_known_folders(provider_name: LPCWSTR) -> Result<(), HRESULT> {
    let Ok(units) = shell32::checked_units::<u16>(provider_name, MAX_PROVIDER_NAME_CCH) else {
        return Err(E_INVALIDARG);
    };
    if units.len() == MAX_PROVIDER_NAME_CCH {
        return Err(E_INVALIDARG);
    }
    if units.as_slice() == KNOWN_FOLDERS_PROVIDER_W {
        Ok(())
    } else {
        Err(E_NOTIMPL)
    }
}

/// `HRESULT WINAPI RegisterChangeNotifications(LPCWSTR pszProviderName, PFN_CHANGE_CALLBACK pfnCallback)`
/// (`windows.storage.dll` Wine ord `#10`, Win11 ord `#60`, RVA `0x4b1ee0` -> `0x4b1e00`).
pub unsafe extern "win64" fn RegisterChangeNotifications(
    provider_name: LPCWSTR,
    callback: usize,
) -> HRESULT {
    let Some(cb) = CallbackRef::retain(callback) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = lookup_provider_known_folders(provider_name) {
        return hr;
    }

    let sid = match query_current_user_sid() {
        Ok(sid) => sid,
        Err(hr) => return hr,
    };
    let sid_units = match sid_string_w(&sid) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let mut subkey = Vec::with_capacity(sid_units.len() + 1 + USER_SHELL_FOLDERS_SUBKEY.len() + 1);
    subkey.extend_from_slice(&sid_units);
    subkey.push(b'\\' as u16);
    subkey.extend(USER_SHELL_FOLDERS_SUBKEY.encode_utf16());
    subkey.push(0);

    let mut hkey: HANDLE = null_mut();
    let create_rc = RegCreateKeyExW(
        HKEY_USERS,
        subkey.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_NOTIFY,
        null_mut(),
        &mut hkey,
        null_mut(),
    );
    if create_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(create_rc);
    }

    let reg_event = Arc::new(Event::new(false, false, None));
    let reg_event_handle = handles::insert(reg_event.clone());
    let watcher_handles = WatcherHandles {
        key: hkey as usize,
        event_handle: reg_event_handle as usize,
    };

    let arm_rc = RegNotifyChangeKeyValue(hkey, FALSE, REG_NOTIFY_FILTER, reg_event_handle, TRUE);
    if arm_rc != err::ERROR_SUCCESS {
        return hresult_from_win32(arm_rc);
    }

    let control = Arc::new(WatcherControl::new());
    let worker = WatcherWorker {
        sid,
        control: Arc::clone(&control),
        reg_event,
        handles: watcher_handles,
        callback: cb,
    };

    let gate = control.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(error) = crate::thread::spawn(Box::new(move || worker.execute()), 0, false, false) {
        drop(gate);
        log::warn!("RegisterChangeNotifications: could not start worker thread: {error}");
        return E_OUTOFMEMORY;
    }
    let displaced = KNOWN_FOLDERS_WATCHER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(Arc::clone(&control));
    drop(gate);
    if let Some(prev) = displaced {
        prev.stop_and_wait();
    }

    S_OK
}

/// `HRESULT WINAPI UnregisterChangeNotifications(LPCWSTR pszProviderName)`
/// (`windows.storage.dll` Wine ord `#11`, Win11 ord `#73`, RVA `0x4b2290` -> `0x4b21c0`).
pub unsafe extern "win64" fn UnregisterChangeNotifications(provider_name: LPCWSTR) -> HRESULT {
    if let Err(hr) = lookup_provider_known_folders(provider_name) {
        return hr;
    }
    let active = KNOWN_FOLDERS_WATCHER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(ctrl) = active {
        ctrl.stop_and_wait();
    }
    S_OK
}

// ---------------------------------------------------------------------------
// SendNotificationsForLibraryItem helpers & export
// ---------------------------------------------------------------------------

struct GuardedComPtr(*mut c_void);

impl GuardedComPtr {
    unsafe fn retain(raw: *mut c_void) -> Result<Self, HRESULT> {
        let addref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        let _ = crate::call_guest8(addref, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(raw))
    }

    unsafe fn from_raw(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_FAIL);
        }
        interface::method(raw, 2)?;
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    unsafe fn query_interface(&self, iid: &Guid) -> Result<Self, HRESULT> {
        let qi = interface::method(self.0, 0)?;
        let iid_bytes = iid.to_bytes();
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            qi,
            self.0 as u64,
            iid_bytes.as_ptr() as u64,
            (&mut out as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Self::from_raw(out)
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = interface::method(self.0, 2) {
                let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn read_pidl_bytes_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let addr = (pidl as usize).checked_add(pos)?;
        if inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let cb = (addr as *const u16).read_unaligned() as usize;
        if cb == 0 {
            if out.len().checked_add(2)? > MAX_PIDL_BYTES {
                return None;
            }
            out.extend_from_slice(&0u16.to_le_bytes());
            return Some(out);
        }
        if cb < 2 || out.len().checked_add(cb)? > MAX_PIDL_BYTES {
            return None;
        }
        if inaccessible(addr, cb, false).is_some() {
            return None;
        }
        let start = out.len();
        out.resize(start + cb, 0);
        std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr().add(start), cb);
        pos = pos.checked_add(cb)?;
    }
}

/// `GetRelatedItem<IIdentityName>(psi, NULL, true, IID_IShellItem, ppv)` (`0x18014c8ec`).
unsafe fn get_related_identity_item(psi: &GuardedComPtr) -> Result<GuardedComPtr, HRESULT> {
    if let Ok(bind_to_handler) = interface::method(psi.as_ptr(), 3) {
        let bhid = BHID_SFOBJECT.to_bytes();
        let iid_id = IID_IIDENTITY_NAME.to_bytes();
        let mut raw_id: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            bind_to_handler,
            psi.as_ptr() as u64,
            0,
            bhid.as_ptr() as u64,
            iid_id.as_ptr() as u64,
            (&mut raw_id as *mut *mut c_void) as u64,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 {
            if let Ok(id_obj) = GuardedComPtr::from_raw(raw_id) {
                if let Ok(get_item) = interface::method(id_obj.as_ptr(), 4) {
                    let mut raw_inner: *mut c_void = null_mut();
                    let hr_item = crate::call_guest8(
                        get_item,
                        id_obj.as_ptr() as u64,
                        (&mut raw_inner as *mut *mut c_void) as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as HRESULT;
                    if hr_item >= 0 {
                        if let Ok(inner) = GuardedComPtr::from_raw(raw_inner) {
                            if let Ok(as_item) = inner.query_interface(&IID_IShellItem) {
                                return Ok(as_item);
                            }
                        }
                    }
                }
            }
        }
    }
    psi.query_interface(&IID_IShellItem)
}

/// `BindUpToInterface(psi, ppidlRel, riid, ppv)` (`0x18014fefc`).
unsafe fn bind_up_to_interface(
    psi: &GuardedComPtr,
    target_iid: &Guid,
) -> Result<(GuardedComPtr, Vec<u8>), HRESULT> {
    let mut cur = GuardedComPtr::retain(psi.as_ptr())?;
    let mut rel_pidl = vec![0u8, 0u8];
    let bhid = BHID_SFOBJECT.to_bytes();
    let iid_bytes = target_iid.to_bytes();

    for _ in 0..MAX_PARENT_WALK {
        if let Ok(bind_to_handler) = interface::method(cur.as_ptr(), 3) {
            let mut raw_conv: *mut c_void = null_mut();
            let hr = crate::call_guest8(
                bind_to_handler,
                cur.as_ptr() as u64,
                0,
                bhid.as_ptr() as u64,
                iid_bytes.as_ptr() as u64,
                (&mut raw_conv as *mut *mut c_void) as u64,
                0,
                0,
                0,
            ) as HRESULT;
            if hr >= 0 {
                if let Ok(conv) = GuardedComPtr::from_raw(raw_conv) {
                    return Ok((conv, rel_pidl));
                }
            }
        }

        let parent_and_item = match cur.query_interface(&IID_IPARENT_AND_ITEM) {
            Ok(p) => p,
            Err(hr) => return Err(hr),
        };
        let get_parent_and_item = interface::method(parent_and_item.as_ptr(), 4)?;
        let mut raw_child: *mut u8 = null_mut();
        let hr_pai = crate::call_guest8(
            get_parent_and_item,
            parent_and_item.as_ptr() as u64,
            0,
            0,
            (&mut raw_child as *mut *mut u8) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        drop(parent_and_item);
        if hr_pai < 0 || raw_child.is_null() {
            return Err(if hr_pai < 0 { hr_pai } else { E_FAIL });
        }

        let child_bytes = read_pidl_bytes_checked(raw_child);
        CoTaskMemFree(raw_child.cast());
        let Some(child_bytes) = child_bytes else {
            return Err(E_FAIL);
        };
        let prefix_len = child_bytes.len().saturating_sub(2);
        let Some(total_len) = prefix_len.checked_add(rel_pidl.len()) else {
            return Err(E_OUTOFMEMORY);
        };
        if total_len > MAX_PIDL_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        let mut combined = Vec::with_capacity(total_len);
        combined.extend_from_slice(&child_bytes[..prefix_len]);
        combined.extend_from_slice(&rel_pidl);
        rel_pidl = combined;

        let get_parent = interface::method(cur.as_ptr(), 4)?;
        let mut raw_parent: *mut c_void = null_mut();
        let hr_parent = crate::call_guest8(
            get_parent,
            cur.as_ptr() as u64,
            (&mut raw_parent as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr_parent < 0 || raw_parent.is_null() {
            return Err(E_NOINTERFACE);
        }
        cur = match GuardedComPtr::from_raw(raw_parent) {
            Ok(p) => p,
            Err(_) => return Err(E_NOINTERFACE),
        };
    }

    Err(E_NOINTERFACE)
}

/// Shared conversion logic for `_ConvertToViewResultItem` (`0x180202b38`, `fallback_loc_type = 0`)
/// and `_ConvertToNavigationItem` (`0x18014fdb4`, `fallback_loc_type = 1`).
unsafe fn convert_library_item(
    psi_id: &GuardedComPtr,
    converter_iid: &Guid,
    fallback_loc_type: u32,
) -> Result<GuardedComPtr, HRESULT> {
    let Ok((conv, rel_pidl)) = bind_up_to_interface(psi_id, converter_iid) else {
        return psi_id.query_interface(&IID_IShellItem);
    };

    // Disassembly (`0x180202be5..0x180202c11`, `0x18014fe28..0x18014feaf`): if QI for
    // IID_LOCATION_TYPE_QUERY fails, return the QI error without falling back.
    let loc_query = conv.query_interface(&IID_LOCATION_TYPE_QUERY)?;
    let get_loc_type = interface::method(loc_query.as_ptr(), 4)?;
    let mut loc_type: u32 = 0;
    let hr_loc = crate::call_guest8(
        get_loc_type,
        loc_query.as_ptr() as u64,
        (&mut loc_type as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    drop(loc_query);

    if hr_loc < 0 || loc_type == fallback_loc_type {
        return psi_id.query_interface(&IID_IShellItem);
    }

    let convert_method = interface::method(conv.as_ptr(), 3)?;
    let iid_item = IID_IShellItem.to_bytes();
    let mut raw_out: *mut c_void = null_mut();
    let hr_conv = crate::call_guest8(
        convert_method,
        conv.as_ptr() as u64,
        rel_pidl.as_ptr() as u64,
        1,
        iid_item.as_ptr() as u64,
        (&mut raw_out as *mut *mut c_void) as u64,
        0,
        0,
        0,
    ) as HRESULT;
    if hr_conv < 0 {
        return Err(hr_conv);
    }
    GuardedComPtr::from_raw(raw_out)
}

/// `_SendNotificationForLibraryItem(SLTIFLAGS flags, IShellItem *psi)` (`0x180202d68`).
unsafe fn send_notification_for_item(flags: DWORD, item: &GuardedComPtr) {
    let mut pidl: *mut u8 = null_mut();
    let hr = shell32::SHGetIDListFromObject(item.as_ptr(), &mut pidl);
    if hr < 0 || pidl.is_null() {
        return;
    }

    if (flags & SLTIF_ITEM_CREATED) != 0 {
        let mut attrs: u32 = 0;
        if let Ok(get_attrs) = interface::method(item.as_ptr(), 6) {
            let _ = crate::call_guest8(
                get_attrs,
                item.as_ptr() as u64,
                SFGAO_STREAM as u64,
                (&mut attrs as *mut u32) as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
        let event = if (attrs & SFGAO_STREAM) != 0 {
            SHCNE_CREATE
        } else {
            SHCNE_MKDIR
        };
        shell32::SHChangeNotify(event, SHCNF_IDLIST | SHCNF_FLUSH, pidl.cast(), null());
    } else {
        shell32::SHChangeNotify(
            SHCNE_UPDATEDIR,
            SHCNF_IDLIST | SHCNF_FLUSH | SHCNF_FLUSHNOWAIT,
            pidl.cast(),
            null(),
        );
    }

    CoTaskMemFree(pidl.cast());
}

/// `void WINAPI SendNotificationsForLibraryItem(DWORD flags, IShellItem *psi)`
/// (`windows.storage.dll` Win11 ord `#575`, RVA `0x2029a0`).
pub unsafe extern "win64" fn SendNotificationsForLibraryItem(flags: DWORD, psi: *mut c_void) {
    shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());

    let Ok(item) = GuardedComPtr::retain(psi) else {
        return;
    };
    let Ok(psi_id) = get_related_identity_item(&item) else {
        return;
    };

    if let Ok(psi_view) = convert_library_item(&psi_id, &IID_VIEW_RESULT_CONVERTER, 0) {
        send_notification_for_item(flags, &psi_view);
    }
    if let Ok(psi_nav) = convert_library_item(&psi_id, &IID_NAVIGATION_CONVERTER, 1) {
        send_notification_for_item(flags, &psi_nav);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteValueW, RegSetValueExW};
    use crate::com::{
        com_add_ref, com_call_release, com_release, read_guid, register_vtable_once, ComObj,
        IID_IPersistIDList,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::misc::shell32::{
        SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotifyDeregister,
        SHChangeNotifyRegister, SHCreateItemFromParsingName, SHGetPathFromIDListW,
    };
    use crate::types::HWND;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::OnceLock;
    use std::time::Duration;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    #[derive(Debug)]
    struct CallbackHit {
        tag: u32,
        provider: String,
        sid: Vec<u8>,
        cb_data: u32,
        pb_data: usize,
        tid: ThreadId,
    }

    static HIT_SENDER: Mutex<Option<Sender<CallbackHit>>> = Mutex::new(None);
    static SELF_UNREGISTER: AtomicBool = AtomicBool::new(false);

    unsafe fn record_hit(tag: u32, rcx: u64, rdx: u64, r8: u64, r9: u64) -> u64 {
        let provider = crate::strings::from_wide(rcx as LPCWSTR);
        let sid_ptr = rdx as *const u8;
        let sid = if !sid_ptr.is_null() {
            let len = GetLengthSid(sid_ptr) as usize;
            std::slice::from_raw_parts(sid_ptr, len).to_vec()
        } else {
            Vec::new()
        };
        if SELF_UNREGISTER.swap(false, Ordering::AcqRel) {
            let w = to_wide_z(KNOWN_FOLDERS_PROVIDER);
            assert_eq!(UnregisterChangeNotifications(w.as_ptr()), S_OK);
        }
        let sender = HIT_SENDER.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = sender {
            let _ = tx.send(CallbackHit {
                tag,
                provider,
                sid,
                cb_data: r8 as u32,
                pb_data: r9 as usize,
                tid: std::thread::current().id(),
            });
        }
        S_OK as u32 as u64
    }

    unsafe extern "win64" fn settings_cb_one(
        rcx: u64,
        rdx: u64,
        r8: u64,
        r9: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        record_hit(1, rcx, rdx, r8, r9)
    }

    unsafe extern "win64" fn settings_cb_two(
        rcx: u64,
        rdx: u64,
        r8: u64,
        r9: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        record_hit(2, rcx, rdx, r8, r9)
    }

    unsafe fn open_user_shell_folders_key() -> HANDLE {
        let sid_units = sid_string_w(&query_current_user_sid().unwrap()).unwrap();
        let mut subkey = Vec::new();
        subkey.extend_from_slice(&sid_units);
        subkey.push(b'\\' as u16);
        subkey.extend(USER_SHELL_FOLDERS_SUBKEY.encode_utf16());
        subkey.push(0);
        let mut hkey: HANDLE = null_mut();
        let rc = RegCreateKeyExW(
            HKEY_USERS,
            subkey.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_SET_VALUE | KEY_NOTIFY,
            null_mut(),
            &mut hkey,
            null_mut(),
        );
        assert_eq!(rc, err::ERROR_SUCCESS);
        hkey
    }

    #[test]
    fn register_and_unregister_validation_unaligned_and_guard_pages() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let known_w = to_wide_z(KNOWN_FOLDERS_PROVIDER);
            let unknown_w = to_wide_z("OtherSettingsProvider");
            let lower_w = to_wide_z("knownfolderssettingsprovider");

            // Invalid callbacks rejected with E_INVALIDARG.
            assert_eq!(
                RegisterChangeNotifications(known_w.as_ptr(), 0),
                E_INVALIDARG
            );
            let stack_data = [0x90u8; 16];
            assert_eq!(
                RegisterChangeNotifications(known_w.as_ptr(), stack_data.as_ptr() as usize),
                E_INVALIDARG
            );

            // Null & unknown providers.
            assert_eq!(
                RegisterChangeNotifications(null(), settings_cb_one as *const () as usize),
                E_INVALIDARG
            );
            assert_eq!(
                RegisterChangeNotifications(
                    unknown_w.as_ptr(),
                    settings_cb_one as *const () as usize
                ),
                E_NOTIMPL
            );
            assert_eq!(
                RegisterChangeNotifications(
                    lower_w.as_ptr(),
                    settings_cb_one as *const () as usize
                ),
                E_NOTIMPL
            );
            assert_eq!(UnregisterChangeNotifications(null()), E_INVALIDARG);
            assert_eq!(UnregisterChangeNotifications(unknown_w.as_ptr()), E_NOTIMPL);
            assert_eq!(UnregisterChangeNotifications(lower_w.as_ptr()), E_NOTIMPL);
            assert_eq!(UnregisterChangeNotifications(known_w.as_ptr()), S_OK);

            // Guard-page boundary tests.
            let region = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    region.cast::<u8>().add(GUARD_STRIDE).cast(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                TRUE
            );
            let guard = region.cast::<u8>().add(GUARD_STRIDE);
            assert_eq!(
                RegisterChangeNotifications(guard.cast(), settings_cb_one as *const () as usize),
                E_INVALIDARG
            );
            assert_eq!(UnregisterChangeNotifications(guard.cast()), E_INVALIDARG);

            // Unterminated prefix straddling into guard page fails safely.
            let prefix_bytes = (KNOWN_FOLDERS_PROVIDER_W.len() - 4) * 2;
            std::ptr::copy_nonoverlapping(
                known_w.as_ptr().cast::<u8>(),
                guard.sub(prefix_bytes),
                prefix_bytes,
            );
            assert_eq!(
                RegisterChangeNotifications(
                    guard.sub(prefix_bytes).cast(),
                    settings_cb_one as *const () as usize
                ),
                E_INVALIDARG
            );

            // NUL-terminated provider string flush against guard page succeeds.
            let full_bytes = known_w.len() * 2;
            std::ptr::copy_nonoverlapping(
                known_w.as_ptr().cast::<u8>(),
                guard.sub(full_bytes),
                full_bytes,
            );
            assert_eq!(
                RegisterChangeNotifications(
                    guard.sub(full_bytes).cast(),
                    settings_cb_one as *const () as usize
                ),
                S_OK
            );
            assert_eq!(
                UnregisterChangeNotifications(guard.sub(full_bytes).cast()),
                S_OK
            );

            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn register_delivers_live_registry_events_replacement_and_self_unregister() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let expected_sid = query_current_user_sid().unwrap();
            let known_w = to_wide_z(KNOWN_FOLDERS_PROVIDER);
            let (tx, rx) = mpsc::channel();
            *HIT_SENDER.lock().unwrap() = Some(tx);
            SELF_UNREGISTER.store(false, Ordering::Release);

            // Unaligned LPCWSTR at odd byte offset.
            let mut unaligned = vec![0x5Au8; known_w.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                known_w.as_ptr().cast::<u8>(),
                unaligned.as_mut_ptr().add(1),
                known_w.len() * 2,
            );
            let unaligned_ptr = unaligned.as_ptr().add(1).cast::<u16>();

            assert_eq!(
                RegisterChangeNotifications(unaligned_ptr, settings_cb_one as *const () as usize),
                S_OK
            );
            assert_eq!(unaligned[0], 0x5A);
            assert_eq!(unaligned[1 + known_w.len() * 2], 0x5A);

            let hkey = open_user_shell_folders_key();
            let val_name = to_wide_z("Notify71TestValue");
            let val1 = to_wide_z(r"C:\Temp\Notify71A");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    val1.as_ptr().cast(),
                    (val1.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );

            let hit1 = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first callback");
            assert_eq!(hit1.tag, 1);
            assert_eq!(hit1.provider, KNOWN_FOLDERS_PROVIDER);
            assert_eq!(hit1.sid, expected_sid);
            assert_eq!(hit1.cb_data, 0);
            assert_eq!(hit1.pb_data, 0);
            assert_ne!(hit1.tid, std::thread::current().id());

            // Replace callback with callback #2; only callback #2 should receive next event.
            assert_eq!(
                RegisterChangeNotifications(
                    known_w.as_ptr(),
                    settings_cb_two as *const () as usize
                ),
                S_OK
            );
            let val2 = to_wide_z(r"C:\Temp\Notify71B");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    val2.as_ptr().cast(),
                    (val2.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            let hit2 = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second callback");
            assert_eq!(hit2.tag, 2);
            assert_eq!(hit2.provider, KNOWN_FOLDERS_PROVIDER);

            // Re-entrant self-unregister inside callback must not deadlock and stops further hits.
            SELF_UNREGISTER.store(true, Ordering::Release);
            let val3 = to_wide_z(r"C:\Temp\Notify71C");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    val3.as_ptr().cast(),
                    (val3.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            let hit3 = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("self-unreg callback");
            assert_eq!(hit3.tag, 2);

            // Give the worker thread a moment to exit after self-unregister, then mutate again.
            assert_eq!(UnregisterChangeNotifications(known_w.as_ptr()), S_OK);
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());

            let _ = RegCloseKey(hkey);
            *HIT_SENDER.lock().unwrap() = None;
        }
    }

    // --- SendNotificationsForLibraryItem native tests ---

    type WorkerCreate = unsafe extern "win64" fn(usize, HWND, u32, u32, usize, isize) -> HWND;
    const MSG_NOTIFY: u32 = 0x8571;

    thread_local! {
        static EVENTS: std::cell::RefCell<Vec<(i32, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn test_wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        if msg != MSG_NOTIFY {
            return crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp);
        }
        let mut pair: *mut *mut u8 = null_mut();
        let mut event: i32 = 0;
        let lock = SHChangeNotification_Lock(wp as HANDLE, lp as u32, &mut pair, &mut event);
        if !lock.is_null() {
            let mut path = String::new();
            if !pair.is_null() {
                let first = pair.read_unaligned();
                if !first.is_null() {
                    let mut buf = [0u16; 260];
                    if SHGetPathFromIDListW(first, buf.as_mut_ptr()) != FALSE {
                        path = crate::strings::from_wide(buf.as_ptr());
                    }
                }
            }
            EVENTS.with(|e| e.borrow_mut().push((event, path)));
            SHChangeNotification_Unlock(lock);
        }
        0
    }

    // Mock COM objects for testing IIdentityName + BindUpToInterface + View/Nav converters
    // and SFGAO_STREAM -> SHCNE_CREATE dispatch.
    struct MockLocConverter {
        expected_iid: Guid,
        loc_type: u32,
        target_item: *mut c_void,
        convert_calls: Arc<AtomicU32>,
        expected_pidl_bytes: Option<Vec<u8>>,
    }

    impl Drop for MockLocConverter {
        fn drop(&mut self) {
            unsafe {
                if !self.target_item.is_null() {
                    com_call_release(self.target_item);
                }
            }
        }
    }

    unsafe extern "win64" fn conv_qi(
        this: *mut ComObj<MockLocConverter>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let Some(g) = read_guid(iid) else {
            return E_INVALIDARG;
        };
        let inner = ComObj::inner(this);
        if g == inner.expected_iid || g == IID_LOCATION_TYPE_QUERY {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    // Slot 3: Convert(pidlRel, fForce, riid, ppv)
    unsafe extern "win64" fn conv_convert(
        this: *mut ComObj<MockLocConverter>,
        pidl_rel: *const u8,
        force: i32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        if force != TRUE || read_guid(riid) != Some(IID_IShellItem) {
            return E_INVALIDARG;
        }
        if let Some(ref want) = inner.expected_pidl_bytes {
            let got = read_pidl_bytes_checked(pidl_rel);
            if got.as_deref() != Some(want.as_slice()) {
                return E_INVALIDARG;
            }
        }
        inner.convert_calls.fetch_add(1, Ordering::Relaxed);
        let Ok(retained) = GuardedComPtr::retain(inner.target_item) else {
            return E_FAIL;
        };
        ppv.write_unaligned(retained.as_ptr());
        std::mem::forget(retained);
        S_OK
    }

    // Slot 4: GetLocationType(u32 *out)
    unsafe extern "win64" fn conv_get_loc_type(
        this: *mut ComObj<MockLocConverter>,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).loc_type);
        S_OK
    }

    unsafe fn make_mock_converter(
        expected_iid: Guid,
        loc_type: u32,
        target_item: *mut c_void,
        convert_calls: Arc<AtomicU32>,
        expected_pidl_bytes: Option<Vec<u8>>,
    ) -> *mut c_void {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                conv_qi as *const () as usize,
                com_add_ref::<MockLocConverter> as *const () as usize,
                com_release::<MockLocConverter> as *const () as usize,
                conv_convert as *const () as usize,
                conv_get_loc_type as *const () as usize,
            ]
        });
        let retained = GuardedComPtr::retain(target_item).unwrap();
        let raw_target = retained.as_ptr();
        std::mem::forget(retained);
        ComObj::new(
            vtbl,
            MockLocConverter {
                expected_iid,
                loc_type,
                target_item: raw_target,
                convert_calls,
                expected_pidl_bytes,
            },
        )
        .cast()
    }

    struct MockIdentity {
        inner_item: *mut c_void,
    }

    impl Drop for MockIdentity {
        fn drop(&mut self) {
            unsafe {
                if !self.inner_item.is_null() {
                    com_call_release(self.inner_item);
                }
            }
        }
    }

    unsafe extern "win64" fn ident_qi(
        this: *mut ComObj<MockIdentity>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(iid) == Some(IID_IIDENTITY_NAME) {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn ident_unused(
        _this: *mut ComObj<MockIdentity>,
        _out: *mut *mut u8,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn ident_get_item(
        this: *mut ComObj<MockIdentity>,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let Ok(retained) = GuardedComPtr::retain(ComObj::inner(this).inner_item) else {
            return E_FAIL;
        };
        out.write_unaligned(retained.as_ptr());
        std::mem::forget(retained);
        S_OK
    }

    unsafe fn make_mock_identity(inner_item: *mut c_void) -> *mut c_void {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                ident_qi as *const () as usize,
                com_add_ref::<MockIdentity> as *const () as usize,
                com_release::<MockIdentity> as *const () as usize,
                ident_unused as *const () as usize,
                ident_get_item as *const () as usize,
            ]
        });
        let retained = GuardedComPtr::retain(inner_item).unwrap();
        let raw_inner = retained.as_ptr();
        std::mem::forget(retained);
        ComObj::new(
            vtbl,
            MockIdentity {
                inner_item: raw_inner,
            },
        )
        .cast()
    }

    struct MockParentAndItem {
        child_pidl: Vec<u8>,
    }

    unsafe extern "win64" fn pai_qi(
        this: *mut ComObj<MockParentAndItem>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(iid) == Some(IID_IPARENT_AND_ITEM) {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn pai_set(
        _this: *mut ComObj<MockParentAndItem>,
        _a: *const u8,
        _b: *mut c_void,
        _c: *const u8,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn pai_get(
        this: *mut ComObj<MockParentAndItem>,
        _parent: *mut *mut u8,
        _psf: *mut *mut c_void,
        child: *mut *mut u8,
    ) -> HRESULT {
        let bytes = &ComObj::inner(this).child_pidl;
        let buf = CoTaskMemAlloc(bytes.len()).cast::<u8>();
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        child.write_unaligned(buf);
        S_OK
    }

    unsafe fn make_mock_parent_and_item(child_pidl: Vec<u8>) -> *mut c_void {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                pai_qi as *const () as usize,
                com_add_ref::<MockParentAndItem> as *const () as usize,
                com_release::<MockParentAndItem> as *const () as usize,
                pai_set as *const () as usize,
                pai_get as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockParentAndItem { child_pidl }).cast()
    }

    struct MockPersistIdList {
        pidl_source: *mut c_void,
    }

    impl Drop for MockPersistIdList {
        fn drop(&mut self) {
            unsafe {
                if !self.pidl_source.is_null() {
                    com_call_release(self.pidl_source);
                }
            }
        }
    }

    unsafe extern "win64" fn persist_qi(
        this: *mut ComObj<MockPersistIdList>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(iid) == Some(IID_IPersistIDList) {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn persist_get_class_id(
        _this: *mut ComObj<MockPersistIdList>,
        _clsid: *mut Guid,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn persist_set(
        _this: *mut ComObj<MockPersistIdList>,
        _pidl: *const u8,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn persist_get(
        this: *mut ComObj<MockPersistIdList>,
        ppidl: *mut *mut u8,
    ) -> HRESULT {
        shell32::SHGetIDListFromObject(ComObj::inner(this).pidl_source, ppidl)
    }

    unsafe fn make_mock_persist_idlist(pidl_source: *mut c_void) -> *mut c_void {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                persist_qi as *const () as usize,
                com_add_ref::<MockPersistIdList> as *const () as usize,
                com_release::<MockPersistIdList> as *const () as usize,
                persist_get_class_id as *const () as usize,
                persist_set as *const () as usize,
                persist_get as *const () as usize,
            ]
        });
        let retained = GuardedComPtr::retain(pidl_source).unwrap();
        let raw = retained.as_ptr();
        std::mem::forget(retained);
        ComObj::new(vtbl, MockPersistIdList { pidl_source: raw }).cast()
    }

    struct MockLibraryItem {
        identity_target: *mut c_void,
        parent_item: *mut c_void,
        child_pidl: Option<Vec<u8>>,
        pidl_source: *mut c_void,
        view_target: *mut c_void,
        nav_target: *mut c_void,
        expected_pidl_bytes: Option<Vec<u8>>,
        loc_type: u32,
        attrs: u32,
        view_calls: Arc<AtomicU32>,
        nav_calls: Arc<AtomicU32>,
    }

    impl Drop for MockLibraryItem {
        fn drop(&mut self) {
            unsafe {
                for p in [
                    self.identity_target,
                    self.parent_item,
                    self.pidl_source,
                    self.view_target,
                    self.nav_target,
                ] {
                    if !p.is_null() {
                        com_call_release(p);
                    }
                }
            }
        }
    }

    unsafe extern "win64" fn lib_item_qi(
        this: *mut ComObj<MockLibraryItem>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        match read_guid(iid) {
            Some(g) if g == IID_IShellItem => {
                com_add_ref(this);
                out.write_unaligned(this.cast());
                S_OK
            }
            Some(g) if g == IID_IPARENT_AND_ITEM => {
                if let Some(ref child) = inner.child_pidl {
                    out.write_unaligned(make_mock_parent_and_item(child.clone()));
                    S_OK
                } else {
                    out.write_unaligned(null_mut());
                    E_NOINTERFACE
                }
            }
            Some(g) if g == IID_IPersistIDList && !inner.pidl_source.is_null() => {
                out.write_unaligned(make_mock_persist_idlist(inner.pidl_source));
                S_OK
            }
            _ => {
                out.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "win64" fn lib_item_bind(
        this: *mut ComObj<MockLibraryItem>,
        _pbc: *mut c_void,
        bhid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        ppv.write_unaligned(null_mut());
        if read_guid(bhid) != Some(BHID_SFOBJECT) {
            return E_NOINTERFACE;
        }
        let inner = ComObj::inner(this);
        match read_guid(riid) {
            Some(g) if g == IID_IIDENTITY_NAME && !inner.identity_target.is_null() => {
                ppv.write_unaligned(make_mock_identity(inner.identity_target));
                S_OK
            }
            Some(g) if g == IID_VIEW_RESULT_CONVERTER && !inner.view_target.is_null() => {
                ppv.write_unaligned(make_mock_converter(
                    IID_VIEW_RESULT_CONVERTER,
                    inner.loc_type,
                    inner.view_target,
                    Arc::clone(&inner.view_calls),
                    inner.expected_pidl_bytes.clone(),
                ));
                S_OK
            }
            Some(g) if g == IID_NAVIGATION_CONVERTER && !inner.nav_target.is_null() => {
                ppv.write_unaligned(make_mock_converter(
                    IID_NAVIGATION_CONVERTER,
                    inner.loc_type,
                    inner.nav_target,
                    Arc::clone(&inner.nav_calls),
                    inner.expected_pidl_bytes.clone(),
                ));
                S_OK
            }
            _ => E_NOINTERFACE,
        }
    }

    unsafe extern "win64" fn lib_item_get_parent(
        this: *mut ComObj<MockLibraryItem>,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let p = ComObj::inner(this).parent_item;
        if p.is_null() {
            out.write_unaligned(null_mut());
            return E_FAIL;
        }
        let Ok(retained) = GuardedComPtr::retain(p) else {
            out.write_unaligned(null_mut());
            return E_FAIL;
        };
        out.write_unaligned(retained.as_ptr());
        std::mem::forget(retained);
        S_OK
    }

    unsafe extern "win64" fn lib_item_get_name(
        _this: *mut ComObj<MockLibraryItem>,
        _sigdn: u32,
        out: *mut LPWSTR,
    ) -> HRESULT {
        out.write_unaligned(null_mut());
        E_NOTIMPL
    }

    unsafe extern "win64" fn lib_item_get_attrs(
        this: *mut ComObj<MockLibraryItem>,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).attrs & mask);
        S_OK
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn make_mock_library_item(
        identity_target: *mut c_void,
        parent_item: *mut c_void,
        child_pidl: Option<Vec<u8>>,
        pidl_source: *mut c_void,
        view_target: *mut c_void,
        nav_target: *mut c_void,
        expected_pidl_bytes: Option<Vec<u8>>,
        loc_type: u32,
        attrs: u32,
        view_calls: Arc<AtomicU32>,
        nav_calls: Arc<AtomicU32>,
    ) -> *mut c_void {
        static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                lib_item_qi as *const () as usize,
                com_add_ref::<MockLibraryItem> as *const () as usize,
                com_release::<MockLibraryItem> as *const () as usize,
                lib_item_bind as *const () as usize,
                lib_item_get_parent as *const () as usize,
                lib_item_get_name as *const () as usize,
                lib_item_get_attrs as *const () as usize,
            ]
        });
        let retain_opt = |p: *mut c_void| {
            if p.is_null() {
                null_mut()
            } else {
                let g = GuardedComPtr::retain(p).unwrap();
                let r = g.as_ptr();
                std::mem::forget(g);
                r
            }
        };
        ComObj::new(
            vtbl,
            MockLibraryItem {
                identity_target: retain_opt(identity_target),
                parent_item: retain_opt(parent_item),
                child_pidl,
                pidl_source: retain_opt(pidl_source),
                view_target: retain_opt(view_target),
                nav_target: retain_opt(nav_target),
                expected_pidl_bytes,
                loc_type,
                attrs,
                view_calls,
                nav_calls,
            },
        )
        .cast()
    }

    #[test]
    fn send_notifications_for_library_item_covers_files_dirs_and_com_converters() {
        let _u32_guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let win_dir = String::from(r"C:\Temp\ws_notify71_lib");
        let mount = crate::path::tests::temp_mount(&win_dir);
        std::fs::create_dir_all(mount.root.join("FolderA")).unwrap();
        std::fs::create_dir_all(mount.root.join("FolderView")).unwrap();
        std::fs::create_dir_all(mount.root.join("FolderNav")).unwrap();
        std::fs::write(mount.root.join("stream.txt"), b"notify71").unwrap();

        let dir_win = format!(r"{win_dir}\FolderA");
        let view_win = format!(r"{win_dir}\FolderView");
        let nav_win = format!(r"{win_dir}\FolderNav");
        let file_win = format!(r"{win_dir}\stream.txt");

        unsafe {
            let create: WorkerCreate =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 278).unwrap());
            let proc = crate::user32::register_typed_host_wndproc(test_wndproc);
            let hwnd = create(proc, -3isize as HWND, 0, 0, 0, 0);
            assert!(!hwnd.is_null());

            let entry = [0u64; 2];
            let reg_id = SHChangeNotifyRegister(
                hwnd,
                0x8002, // SHCNRF_NewDelivery | SHCNRF_ShellLevel
                SHCNE_CREATE | SHCNE_MKDIR | SHCNE_UPDATEDIR,
                MSG_NOTIFY,
                1,
                entry.as_ptr().cast(),
            );
            assert_ne!(reg_id, 0);

            // Null and bogus pointers must not crash or emit events.
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(0, null_mut());
            SendNotificationsForLibraryItem(2, 0x10usize as *mut c_void);
            EVENTS.with(|e| assert!(e.borrow().is_empty()));

            let open_item = |p: &str| -> *mut c_void {
                let mut out: *mut c_void = null_mut();
                assert_eq!(
                    SHCreateItemFromParsingName(
                        to_wide_z(p).as_ptr(),
                        null_mut(),
                        IID_IShellItem.to_bytes().as_ptr(),
                        &mut out,
                    ),
                    S_OK
                );
                out
            };
            let dir_item = open_item(&dir_win);
            let view_item = open_item(&view_win);
            let nav_item = open_item(&nav_win);
            let file_item = open_item(&file_win);

            // Standard directory item with flags=0 -> two SHCNE_UPDATEDIR notifications.
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(0, dir_item);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert_eq!(ev[0].0, SHCNE_UPDATEDIR);
                assert_eq!(ev[1].0, SHCNE_UPDATEDIR);
                assert!(ev[0].1.eq_ignore_ascii_case(&dir_win));
            });

            // Standard directory item with flags=2 -> two SHCNE_MKDIR notifications.
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(SLTIF_ITEM_CREATED, dir_item);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert_eq!(ev[0].0, SHCNE_MKDIR);
                assert_eq!(ev[1].0, SHCNE_MKDIR);
            });

            // Stream-attributed COM IShellItem (SFGAO_STREAM) with flags=2 -> two SHCNE_CREATE.
            let stream_item = make_mock_library_item(
                null_mut(),
                null_mut(),
                None,
                file_item,
                null_mut(),
                null_mut(),
                None,
                0,
                SFGAO_STREAM,
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
            );
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(SLTIF_ITEM_CREATED, stream_item);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert_eq!(ev[0].0, SHCNE_CREATE);
                assert_eq!(ev[1].0, SHCNE_CREATE);
                assert!(ev[0].1.eq_ignore_ascii_case(&file_win));
            });

            // Parent-walk + IIdentityName + loc_type=2 converts BOTH view & nav targets and
            // prepends child PIDL segment collected via IParentAndItem::GetParentAndItem.
            let child_seg = vec![4u8, 0, 0x31, 0x32, 0, 0];
            let view_calls = Arc::new(AtomicU32::new(0));
            let nav_calls = Arc::new(AtomicU32::new(0));
            let parent_lib = make_mock_library_item(
                null_mut(),
                null_mut(),
                None,
                dir_item,
                view_item,
                nav_item,
                Some(child_seg.clone()),
                2,
                0,
                Arc::clone(&view_calls),
                Arc::clone(&nav_calls),
            );
            let child_identity = make_mock_library_item(
                null_mut(),
                parent_lib,
                Some(child_seg),
                dir_item,
                null_mut(),
                null_mut(),
                None,
                2,
                0,
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
            );
            let wrapper_mock = make_mock_library_item(
                child_identity,
                null_mut(),
                None,
                null_mut(),
                null_mut(),
                null_mut(),
                None,
                2,
                0,
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
            );
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(0, wrapper_mock);
            assert_eq!(view_calls.load(Ordering::Relaxed), 1);
            assert_eq!(nav_calls.load(Ordering::Relaxed), 1);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert!(ev[0].1.eq_ignore_ascii_case(&view_win));
                assert!(ev[1].1.eq_ignore_ascii_case(&nav_win));
            });

            // loc_type=0: view falls back to identity item (dir_item), nav converts to nav_item.
            let view_calls_0 = Arc::new(AtomicU32::new(0));
            let nav_calls_0 = Arc::new(AtomicU32::new(0));
            let loc0_item = make_mock_library_item(
                null_mut(),
                null_mut(),
                None,
                dir_item,
                view_item,
                nav_item,
                None,
                0,
                0,
                Arc::clone(&view_calls_0),
                Arc::clone(&nav_calls_0),
            );
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(0, loc0_item);
            assert_eq!(view_calls_0.load(Ordering::Relaxed), 0);
            assert_eq!(nav_calls_0.load(Ordering::Relaxed), 1);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert!(ev[0].1.eq_ignore_ascii_case(&dir_win));
                assert!(ev[1].1.eq_ignore_ascii_case(&nav_win));
            });

            // loc_type=1: view converts to view_item, nav falls back to identity item (dir_item).
            let view_calls_1 = Arc::new(AtomicU32::new(0));
            let nav_calls_1 = Arc::new(AtomicU32::new(0));
            let loc1_item = make_mock_library_item(
                null_mut(),
                null_mut(),
                None,
                dir_item,
                view_item,
                nav_item,
                None,
                1,
                0,
                Arc::clone(&view_calls_1),
                Arc::clone(&nav_calls_1),
            );
            EVENTS.with(|e| e.borrow_mut().clear());
            SendNotificationsForLibraryItem(0, loc1_item);
            assert_eq!(view_calls_1.load(Ordering::Relaxed), 1);
            assert_eq!(nav_calls_1.load(Ordering::Relaxed), 0);
            EVENTS.with(|e| {
                let ev = e.borrow();
                assert_eq!(ev.len(), 2);
                assert!(ev[0].1.eq_ignore_ascii_case(&view_win));
                assert!(ev[1].1.eq_ignore_ascii_case(&dir_win));
            });

            com_call_release(loc1_item);
            com_call_release(loc0_item);
            com_call_release(wrapper_mock);
            com_call_release(child_identity);
            com_call_release(parent_lib);
            com_call_release(stream_item);
            com_call_release(dir_item);
            com_call_release(view_item);
            com_call_release(nav_item);
            com_call_release(file_item);

            assert_eq!(SHChangeNotifyDeregister(reg_id), TRUE);
            assert_eq!(crate::user32::window::DestroyWindow(hwnd), TRUE);
        }
    }
}
