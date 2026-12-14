//! Retail-verified guest-local `cfgmgr32.dll` exports replacing Wine 12 stub
//! declarations in `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `cfgmgr32.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 13 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d -s` against the SHA-verified
//! Microsoft x64 `cfgmgr32.dll` reference binary
//! (`sha256: a8027c8671a07b130d72d145254b3417c8e816f53547b8ecde4f5fc189439bfb`,
//! 216 exports, ImageBase `0x180000000`):
//!
//! - **Implemented (1 export — genuine guest-local PnP notification lifecycle)**:
//!   - `CMP_Register_Notification` (retail ord `#7`, RVA `0x1f880`; called directly
//!     by `CM_Register_Notification` at ord `#212`, RVA `0x1f860`, which moves
//!     `r9` (`pNotifyContext`) to stack slot `[rsp+0x20]` and zeroes `r9`
//!     (`pszClientName`) before calling `CMP_Register_Notification`; helpers
//!     `StringCchCopyW` at `0x15620`, filter copy `0x21038`, Win32->CR map
//!     `0x6264`, SEH->CR map `0x2cff8`):
//!     `CONFIGRET WINAPI CMP_Register_Notification(PCM_NOTIFY_FILTER pFilter,
//!     PVOID pContext, PCM_NOTIFY_CALLBACK pCallback, LPCWSTR pszClientName,
//!     PHCMNOTIFICATION pNotifyContext)`.
//!     Validates writable `pNotifyContext` (unaligned-safe, `CR_FAILURE` if
//!     inaccessible, cleared to `NULL` before further checks), validates
//!     `pFilter` (`0x1a0`-byte `CM_NOTIFY_FILTER` header/type/flags) and non-null
//!     `pCallback` (`CR_INVALID_DATA`) before reading optional `pszClientName`,
//!     safely probes up to `0x104` (260) UTF-16 code units of `pszClientName`
//!     (`CR_FAILURE` on unreadable address; strings >= 260 units fall back to
//!     the module path without failing, matching retail `0x18001fa84..0x18001fab8`),
//!     and delegates live registration, callback PE validation/pinning, worker
//!     delivery (with hub lock released before guest callback), and
//!     `CM_Unregister_Notification` draining to the existing
//!     `setupapi::cfgmgr::notifications` provider.
//!
//! - **Withheld (12 exports — remain Wine 12 exception thunks)**:
//!   - Retired failure-only stubs in retail x64 `cfgmgr32.dll` (4 exports):
//!     - `CMP_GetBlockedDriverInfo` (ord `#1`, RVA `0x26ae0`): checks
//!       `Length != NULL`, `Buffer != NULL || *Length == 0` (`CR_INVALID_POINTER`),
//!       `ulFlags == 0` (`CR_INVALID_FLAG`), then unconditionally returns
//!       `CR_CALL_NOT_IMPLEMENTED` (`0x34`).
//!     - `CMP_Init_Detection` (ord `#5`, RVA `0x26b90`): returns
//!       `CR_CALL_NOT_IMPLEMENTED` (`0x34`) when `ulPrivateID == 0x07020420`,
//!       else `CR_INVALID_DATA` (`0x1f`).
//!     - `CM_Run_Detection` (ord `#223`, RVA `0x26f80`): returns
//!       `CR_INVALID_FLAG` (`0x04`) when `(ulFlags & 0x7ffffff8) != 0`, else
//!       `CR_CALL_NOT_IMPLEMENTED` (`0x34`).
//!     - `CM_Run_Detection_Ex` (ord `#224`, RVA `0x26fa0`): checks local machine
//!       handle (`0` or `0x484d5050`, else `CR_INVALID_POINTER`), then
//!       `(ulFlags & 0x7ffffff8) != 0` (`CR_INVALID_FLAG`), else
//!       `CR_CALL_NOT_IMPLEMENTED` (`0x34`).
//!   - Retired inert no-op stubs in retail x64 `cfgmgr32.dll` (2 exports):
//!     - `CMP_RegisterServiceNotification` (ord `#6`, RVA `0x27160`): 3-byte
//!       `xor eax, eax; ret` ignoring all arguments and returning `0` with no
//!       state or verifiable arity.
//!     - `CMP_Report_LogOn` (ord `#8`, RVA `0x26bb0`): retired Winlogon private
//!       handshake that only tests `ecx == 0x07020420` (`CR_SUCCESS` vs
//!       `CR_INVALID_DATA`), ignores its second argument, and has zero
//!       observable state or side effect.
//!   - Undocumented `DeviceInstall` async RPC client stubs requiring an external
//!     `umpnpmgr`/`drvinst` service and driver-verification provider (6 exports):
//!     - `CM_Add_Driver_PackageW` (ord `#11`, RVA `0x22aa0`, inner `0x22bc0`,
//!       NDR64 proc `#5`) and `CM_Add_Driver_Package_ExW` (ord `#12`, RVA
//!       `0x27180`): 9-arg (+ `hMachine`) RPC client stub; `cfgmgr32.dll` does
//!       not validate `ulFlags` or expose the server-side semantics of its
//!       optional string parameters or `[out] PULONG` status word, and no guest
//!       driver-store mutation / `DRIVER_ACTION_VERIFY` service exists.
//!     - `CM_Delete_Driver_PackageW` (ord `#38`, RVA `0x272a0`, inner `0x2d534`,
//!       NDR64 proc `#6`) and `CM_Delete_Driver_Package_ExW` (ord `#39`, RVA
//!       `0x27390`): 5-arg (+ `hMachine`) RPC client stub with no guest driver
//!       package deletion service (`DriverStoreDeleteDriverPackageW` itself
//!       denies mutations).
//!     - `CM_Install_DevNodeW` (ord `#162`, RVA `0x23e90`, inner `0x32360`,
//!       NDR64 proc `#2`) and `CM_Install_DevNode_ExW` (ord `#163`, RVA
//!       `0x2cf00`): 7-arg (+ `hMachine`) RPC client stub (`ulFlags` mask
//!       `0x3ff`) requiring an external device-driver installation service.
//!
//! # Scope and limits
//! - Reuses `setupapi::cfgmgr::notifications` (`CM_Register_Notification` /
//!   `CM_Unregister_Notification`) strictly for guest-local HID/device
//!   notifications; performs zero host policy, hardware, network, identity, or
//!   system modifications.
//! - The optional `pszClientName` diagnostic string is validated for guest read
//!   accessibility up to `0x104` UTF-16 code units (matching retail
//!   `StringCchCopyW`) and is not exposed to any external service.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;

use crate::misc::setupapi::{cfgmgr, CM_Register_Notification};
use crate::types::{HANDLE, LPCWSTR};

const CR_FAILURE: u32 = 0x13;
const CR_INVALID_DATA: u32 = 0x1f;

const FILTER_SIZE: usize = 0x1a0;
const FILTER_TYPE_DEVICEINTERFACE: u32 = 0;
const FILTER_TYPE_DEVICEHANDLE: u32 = 1;
const FILTER_TYPE_DEVICEINSTANCE: u32 = 2;
const FLAG_ALL_INTERFACE_CLASSES: u32 = 1;
const FLAG_ALL_DEVICE_INSTANCES: u32 = 2;
const INSTANCE_ID_UNITS: usize = 200;
const MAX_CLIENT_NAME_CHARS: usize = 0x104;

/// Pre-check the `CM_NOTIFY_FILTER` header/union shape matching retail
/// `CMP_Register_Notification` (`0x18001f9e4..0x18001fa67`) so invalid filters
/// fail with `CR_INVALID_DATA` before touching `pszClientName`.
unsafe fn valid_filter_header(filter: *const u8) -> bool {
    if !cfgmgr::accessible(filter as usize, FILTER_SIZE, false) {
        return false;
    }
    let cb_size = filter.cast::<u32>().read_unaligned();
    if cb_size != FILTER_SIZE as u32 {
        return false;
    }
    let flags = filter.add(4).cast::<u32>().read_unaligned();
    let kind = filter.add(8).cast::<u32>().read_unaligned();
    let reserved = filter.add(12).cast::<u32>().read_unaligned();
    if reserved != 0 || (flags & !(FLAG_ALL_INTERFACE_CLASSES | FLAG_ALL_DEVICE_INSTANCES)) != 0 {
        return false;
    }
    let data = filter.add(16);
    match kind {
        FILTER_TYPE_DEVICEINTERFACE => {
            let class = data.cast::<[u8; 16]>().read_unaligned();
            flags == 0 || (flags == FLAG_ALL_INTERFACE_CLASSES && class == [0u8; 16])
        }
        FILTER_TYPE_DEVICEHANDLE => flags == 0,
        FILTER_TYPE_DEVICEINSTANCE => {
            let first = data.cast::<u16>().read_unaligned();
            match flags {
                0 => {
                    if first == 0 {
                        return false;
                    }
                    (1..INSTANCE_ID_UNITS).any(|i| data.cast::<u16>().add(i).read_unaligned() == 0)
                }
                FLAG_ALL_DEVICE_INSTANCES => first == 0,
                _ => false,
            }
        }
        _ => false,
    }
}

/// Validate readability of the optional `pszClientName` string up to `0x104`
/// UTF-16 code units, matching retail `StringCchCopyW(dst, 0x104, src)` at
/// `0x180015620` (where strings >= `0x104` units fall back to the module path
/// rather than failing, while unreadable addresses fault to SEH `CR_FAILURE`).
unsafe fn valid_client_name(client_name: LPCWSTR) -> bool {
    if client_name.is_null() {
        return true;
    }
    let base = client_name as usize;
    for i in 0..MAX_CLIENT_NAME_CHARS {
        let Some(addr) = base.checked_add(i * 2) else {
            return false;
        };
        if !cfgmgr::accessible(addr, 2, false) {
            return false;
        }
        if (addr as *const u16).read_unaligned() == 0 {
            return true;
        }
    }
    true
}

/// Register a Plug and Play notification callback with an optional client name
/// (`cfgmgr32.dll` ord `#7`, RVA `0x1f880`).
pub unsafe extern "win64" fn CMP_Register_Notification(
    filter: *const u8,
    context: *mut c_void,
    callback: usize,
    client_name: LPCWSTR,
    notify_context: *mut HANDLE,
) -> u32 {
    if !cfgmgr::accessible(notify_context as usize, std::mem::size_of::<HANDLE>(), true) {
        return CR_FAILURE;
    }
    notify_context.write_unaligned(std::ptr::null_mut());
    if filter.is_null() || callback == 0 || !valid_filter_header(filter) {
        return CR_INVALID_DATA;
    }
    if !valid_client_name(client_name) {
        return CR_FAILURE;
    }
    CM_Register_Notification(filter, context, callback, notify_context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::hid::{self, GUID_DEVINTERFACE_HID};
    use crate::misc::setupapi::{CM_Get_Device_IDW, CM_Unregister_Notification};
    use crate::strings::to_wide_z;
    use crate::types::{INVALID_HANDLE_VALUE, TRUE};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::Mutex;
    use std::thread::ThreadId;
    use std::time::Duration;

    const CR_SUCCESS: u32 = 0x00;
    const CR_NO_SUCH_DEVNODE: u32 = 0x0d;

    const ACTION_INTERFACE_ARRIVAL: u32 = 0;
    const ACTION_INTERFACE_REMOVAL: u32 = 1;
    const ACTION_REMOVAL_COMPLETE: u32 = 5;
    const ACTION_INSTANCE_ENUMERATED: u32 = 7;
    const ACTION_INSTANCE_STARTED: u32 = 8;
    const ACTION_INSTANCE_REMOVED: u32 = 9;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_SIZE: usize = 0x4000;

    const WAIT: Duration = Duration::from_secs(5);

    struct Event {
        token: usize,
        action: u32,
        bytes: Vec<u8>,
        worker: ThreadId,
        recursive_status: u32,
    }

    struct CallbackContext {
        report: Sender<Event>,
        release: Mutex<Option<Receiver<()>>>,
    }

    unsafe extern "win64" fn test_callback(
        handle: u64,
        context: u64,
        action: u64,
        data: u64,
        size: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state = &*(context as *const CallbackContext);
        let bytes = std::slice::from_raw_parts(data as *const u8, size as usize).to_vec();
        let event = Event {
            token: handle as usize,
            action: action as u32,
            bytes,
            worker: std::thread::current().id(),
            recursive_status: CM_Unregister_Notification(handle as HANDLE),
        };
        let _ = state.report.send(event);
        if let Some(wait) = state.release.lock().unwrap().take() {
            let _ = wait.recv_timeout(WAIT);
        }
        0
    }

    fn build_unaligned_filter(kind: u32, flags: u32, payload: &[u8]) -> [u8; FILTER_SIZE + 2] {
        let mut buf = [0xAAu8; FILTER_SIZE + 2];
        buf[1..1 + FILTER_SIZE].fill(0);
        buf[1..5].copy_from_slice(&(FILTER_SIZE as u32).to_le_bytes());
        buf[5..9].copy_from_slice(&flags.to_le_bytes());
        buf[9..13].copy_from_slice(&kind.to_le_bytes());
        buf[17..17 + payload.len()].copy_from_slice(payload);
        buf
    }

    fn wide_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    struct Watch {
        token: Option<usize>,
        events: Receiver<Event>,
        _context: Box<CallbackContext>,
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            if let Some(token) = self.token.take() {
                let _ = CM_Unregister_Notification(token as HANDLE);
            }
        }
    }

    impl Watch {
        fn register(
            kind: u32,
            flags: u32,
            payload: &[u8],
            client_name: LPCWSTR,
            wait: Option<Receiver<()>>,
        ) -> Self {
            let (report, events) = mpsc::channel();
            let mut context = Box::new(CallbackContext {
                report,
                release: Mutex::new(wait),
            });
            let filter = build_unaligned_filter(kind, flags, payload);
            let mut raw_out = [0xCCu8; std::mem::size_of::<HANDLE>() + 2];
            let token = unsafe {
                let out = raw_out.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    CMP_Register_Notification(
                        filter.as_ptr().add(1),
                        (&mut *context as *mut CallbackContext).cast(),
                        test_callback as *const () as usize,
                        client_name,
                        out,
                    ),
                    CR_SUCCESS
                );
                out.read_unaligned() as usize
            };
            assert_eq!((raw_out[0], raw_out[raw_out.len() - 1]), (0xCC, 0xCC));
            assert_eq!((filter[0], filter[filter.len() - 1]), (0xAA, 0xAA));
            assert_ne!(token, 0);
            Self {
                token: Some(token),
                events,
                _context: context,
            }
        }

        fn next(&self, expected_action: u32) -> Vec<u8> {
            let event = self.events.recv_timeout(WAIT).unwrap();
            assert_eq!(Some(event.token), self.token);
            assert_eq!(event.action, expected_action);
            assert_ne!(event.worker, std::thread::current().id());
            assert_eq!(event.recursive_status, CR_FAILURE);
            event.bytes
        }
    }

    #[test]
    fn retail_cfgmgr32_export_binds_and_withheld_stay_wine_stubs() {
        let expected: unsafe extern "win64" fn(
            *const u8,
            *mut c_void,
            usize,
            LPCWSTR,
            *mut HANDLE,
        ) -> u32 = CMP_Register_Notification;
        let ptr = crate::lookup("cfgmgr32.dll", "CMP_Register_Notification")
            .expect("CMP_Register_Notification export");
        assert_eq!(ptr, expected as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "CMP_Register_Notification must not be a wine stub"
        );

        for withheld in [
            "CMP_GetBlockedDriverInfo",
            "CMP_Init_Detection",
            "CMP_RegisterServiceNotification",
            "CMP_Report_LogOn",
            "CM_Add_Driver_PackageW",
            "CM_Add_Driver_Package_ExW",
            "CM_Delete_Driver_PackageW",
            "CM_Delete_Driver_Package_ExW",
            "CM_Install_DevNodeW",
            "CM_Install_DevNode_ExW",
            "CM_Run_Detection",
            "CM_Run_Detection_Ex",
        ] {
            let stub_ptr = crate::lookup("cfgmgr32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(stub_ptr),
                "{withheld} must remain a wine stub"
            );
        }
    }

    #[test]
    fn cmp_register_notification_validates_pointers_filters_client_names_and_callbacks() {
        unsafe {
            let cb = test_callback as *const () as usize;
            let valid = build_unaligned_filter(
                FILTER_TYPE_DEVICEINTERFACE,
                FLAG_ALL_INTERFACE_CLASSES,
                &[],
            );

            // Unwritable / null notify_context -> CR_FAILURE.
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    null(),
                    null_mut()
                ),
                CR_FAILURE
            );
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    null(),
                    0x1000usize as *mut HANDLE,
                ),
                CR_FAILURE
            );
            let ro_page = VirtualAlloc(null_mut(), PAGE_SIZE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page, PAGE_SIZE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    null(),
                    ro_page.cast(),
                ),
                CR_FAILURE
            );
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // Invalid filter / null callback precede client_name reads (returns CR_INVALID_DATA
            // and clears *notify_context even when client_name is invalid).
            let mut out: HANDLE = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(null(), null_mut(), cb, 0x1000usize as LPCWSTR, &mut out),
                CR_INVALID_DATA
            );
            assert!(out.is_null());

            out = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    0,
                    0x1000usize as LPCWSTR,
                    &mut out,
                ),
                CR_INVALID_DATA
            );
            assert!(out.is_null());

            // Non-executable callback address rejected with CR_INVALID_DATA.
            let bad_cb = [0xC3u8; 16];
            out = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    bad_cb.as_ptr() as usize,
                    null(),
                    &mut out,
                ),
                CR_INVALID_DATA
            );
            assert!(out.is_null());

            // Bad filter variants: wrong cbSize, nonzero Reserved, bad Flags, ALL_CLASSES+GUID,
            // ALL_INSTANCES+text, unterminated instance string.
            let mut bad_filter = [0u8; FILTER_SIZE];
            out = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );
            assert!(out.is_null());

            bad_filter[..4].copy_from_slice(&(FILTER_SIZE as u32).to_le_bytes());
            bad_filter[12..16].copy_from_slice(&1u32.to_le_bytes()); // Reserved != 0
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );
            bad_filter[12..16].fill(0);

            bad_filter[4..8].copy_from_slice(&4u32.to_le_bytes()); // unknown flag bit
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );

            bad_filter[4..8].copy_from_slice(&FLAG_ALL_INTERFACE_CLASSES.to_le_bytes());
            bad_filter[16..32].copy_from_slice(&GUID_DEVINTERFACE_HID); // non-zero GUID
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );

            bad_filter[4..8].copy_from_slice(&FLAG_ALL_DEVICE_INSTANCES.to_le_bytes());
            bad_filter[8..12].copy_from_slice(&FILTER_TYPE_DEVICEINSTANCE.to_le_bytes());
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );

            bad_filter[4..8].fill(0);
            bad_filter[16..].fill(0x41); // unterminated 200-unit instance string
            assert_eq!(
                CMP_Register_Notification(bad_filter.as_ptr(), null_mut(), cb, null(), &mut out),
                CR_INVALID_DATA
            );

            // Unreadable client_name (direct PAGE_NOACCESS and straddling into PAGE_NOACCESS).
            let pair = VirtualAlloc(
                null_mut(),
                PAGE_SIZE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!pair.is_null());
            let guard = pair.cast::<u8>().add(PAGE_SIZE);
            assert_eq!(
                VirtualProtect(guard.cast(), PAGE_SIZE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            out = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    guard.cast(),
                    &mut out,
                ),
                CR_FAILURE
            );
            assert!(out.is_null());

            // 6 non-NUL WCHARs immediately before PAGE_NOACCESS -> faults at boundary.
            let near_end = guard.sub(12);
            for i in 0..6 {
                near_end
                    .add(i * 2)
                    .cast::<u16>()
                    .write_unaligned(b'A' as u16);
            }
            out = 0xDEADusize as HANDLE;
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    near_end.cast(),
                    &mut out,
                ),
                CR_FAILURE
            );
            assert!(out.is_null());

            // Place NUL at the last readable WCHAR before PAGE_NOACCESS -> succeeds cleanly.
            near_end.add(10).cast::<u16>().write_unaligned(0);
            assert_eq!(
                CMP_Register_Notification(
                    valid.as_ptr().add(1),
                    null_mut(),
                    cb,
                    near_end.cast(),
                    &mut out,
                ),
                CR_SUCCESS
            );
            assert!(!out.is_null());
            assert_eq!(CM_Unregister_Notification(out), CR_SUCCESS);
            assert_eq!(CM_Unregister_Notification(out), CR_INVALID_DATA);
            assert_eq!(VirtualFree(pair, 0, MEM_RELEASE), TRUE);

            // Positive registration with odd-aligned client_name, empty string, and overlong
            // (> 0x104 WCHAR) client_name.
            let name_w = to_wide_z("cfgmgr32-retail-client");
            let mut name_raw = vec![0x55u8; name_w.len() * 2 + 2];
            for (i, &u) in name_w.iter().enumerate() {
                name_raw[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let empty_w = [0u16];
            let mut long_w = vec![b'X' as u16; MAX_CLIENT_NAME_CHARS + 32];
            long_w.push(0);

            for client in [
                null(),
                empty_w.as_ptr(),
                name_raw.as_ptr().add(1).cast::<u16>(),
                long_w.as_ptr(),
            ] {
                let mut raw_h = [0xEEu8; std::mem::size_of::<HANDLE>() + 2];
                let slot = raw_h.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    CMP_Register_Notification(valid.as_ptr().add(1), null_mut(), cb, client, slot),
                    CR_SUCCESS
                );
                let h = slot.read_unaligned();
                assert!(!h.is_null());
                assert_eq!((raw_h[0], raw_h[raw_h.len() - 1]), (0xEE, 0xEE));
                assert_eq!(CM_Unregister_Notification(h), CR_SUCCESS);
                assert_eq!(CM_Unregister_Notification(h), CR_INVALID_DATA);
            }
        }
    }

    #[test]
    fn cmp_register_notification_delivers_live_hid_events_and_waits_on_unregister() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();

        struct DeviceGuard(u64);
        impl Drop for DeviceGuard {
            fn drop(&mut self) {
                hid::device_removed(self.0);
            }
        }

        const DEV_ID_BLOCK: u64 = 0xd5_2200;
        const DEV_ID: u64 = 0xd5_2201;
        let client_iface = to_wide_z("cfgmgr32-retail-hid-iface");

        // Part 1: Verify single-worker callback delivery releases the hub lock before
        // invoking the callback and that CM_Unregister_Notification waits for completion.
        {
            let (release_tx, release_rx) = mpsc::channel();
            let mut blocking_watch = Watch::register(
                FILTER_TYPE_DEVICEINTERFACE,
                FLAG_ALL_INTERFACE_CLASSES,
                &[],
                client_iface.as_ptr(),
                Some(release_rx),
            );
            hid::tests::install_fake_dualsense(DEV_ID_BLOCK);
            let _remove_block = DeviceGuard(DEV_ID_BLOCK);
            let dev_block = hid::devices()
                .into_iter()
                .find(|d| d.desc.id == DEV_ID_BLOCK)
                .expect("fake dualsense (blocking) registered");
            let blocked_arrival = blocking_watch.next(ACTION_INTERFACE_ARRIVAL);
            assert_eq!(&blocked_arrival[..8], &[0; 8]);
            assert_eq!(&blocked_arrival[8..24], &GUID_DEVINTERFACE_HID);
            assert_eq!(
                &blocked_arrival[24..],
                wide_bytes(&format!("{}\0", dev_block.path))
            );

            let blocking_token = blocking_watch.token.take().unwrap();
            let unreg_thread =
                std::thread::spawn(move || CM_Unregister_Notification(blocking_token as HANDLE));
            std::thread::sleep(Duration::from_millis(25));
            assert!(!unreg_thread.is_finished());
            release_tx.send(()).unwrap();
            assert_eq!(unreg_thread.join().unwrap(), CR_SUCCESS);
            assert_eq!(
                CM_Unregister_Notification(blocking_token as HANDLE),
                CR_INVALID_DATA
            );
        }

        // Part 2: Verify live arrival and removal across DEVICEINTERFACE, DEVICEINSTANCE,
        // and DEVICEHANDLE filters registered through CMP_Register_Notification.
        let mut iface_watch = Watch::register(
            FILTER_TYPE_DEVICEINTERFACE,
            0,
            &GUID_DEVINTERFACE_HID,
            client_iface.as_ptr(),
            None,
        );
        let inst_watch = Watch::register(
            FILTER_TYPE_DEVICEINSTANCE,
            FLAG_ALL_DEVICE_INSTANCES,
            &[],
            null(),
            None,
        );

        hid::tests::install_fake_dualsense(DEV_ID);
        let remove = DeviceGuard(DEV_ID);
        let dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == DEV_ID)
            .expect("fake dualsense registered");

        // Verify interface arrival payload.
        let arrival = iface_watch.next(ACTION_INTERFACE_ARRIVAL);
        assert_eq!(&arrival[..8], &[0; 8]);
        assert_eq!(&arrival[8..24], &GUID_DEVINTERFACE_HID);
        assert_eq!(&arrival[24..], wide_bytes(&format!("{}\0", dev.path)));

        // Verify instance arrival payload via CM_Get_Device_IDW.
        let mut id_buf = [0u16; 256];
        unsafe {
            assert_eq!(
                CM_Get_Device_IDW(dev.inst, id_buf.as_mut_ptr(), id_buf.len() as u32, 0),
                CR_SUCCESS
            );
        }
        let id_len = id_buf.iter().position(|&c| c == 0).unwrap();
        let id_str = String::from_utf16(&id_buf[..id_len]).unwrap();
        let enumerated = inst_watch.next(ACTION_INSTANCE_ENUMERATED);
        assert_eq!(&enumerated[..8], &[2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&enumerated[8..], wide_bytes(&format!("{id_str}\0")));
        assert_eq!(inst_watch.next(ACTION_INSTANCE_STARTED), enumerated);

        // Open HID handle and watch DEVICEHANDLE removal with an overlong client name.
        let open = hid::create_file(&dev.path, 0, 0).expect("open fake hid");
        assert_ne!(open, INVALID_HANDLE_VALUE);
        let mut long_name = vec![b'C' as u16; MAX_CLIENT_NAME_CHARS + 16];
        long_name.push(0);
        let handle_watch = Watch::register(
            FILTER_TYPE_DEVICEHANDLE,
            0,
            &(open as usize).to_le_bytes(),
            long_name.as_ptr(),
            None,
        );

        // Remove device and verify removal notifications across all three filter kinds.
        drop(remove);
        assert_eq!(iface_watch.next(ACTION_INTERFACE_REMOVAL), arrival);
        assert_eq!(inst_watch.next(ACTION_INSTANCE_REMOVED), enumerated);
        let removal_complete = handle_watch.next(ACTION_REMOVAL_COMPLETE);
        assert_eq!(&removal_complete[..8], &[1, 0, 0, 0, 0, 0, 0, 0]);

        // Unregistering iface_watch succeeds cleanly.
        let iface_token = iface_watch.token.take().unwrap();
        assert_eq!(
            CM_Unregister_Notification(iface_token as HANDLE),
            CR_SUCCESS
        );

        // Post-removal DEVICEHANDLE registration fails honestly with CR_NO_SUCH_DEVNODE.
        let stale_filter =
            build_unaligned_filter(FILTER_TYPE_DEVICEHANDLE, 0, &(open as usize).to_le_bytes());
        let mut out: HANDLE = 0xDEADusize as HANDLE;
        unsafe {
            assert_eq!(
                CMP_Register_Notification(
                    stale_filter.as_ptr().add(1),
                    null_mut(),
                    test_callback as *const () as usize,
                    client_iface.as_ptr(),
                    &mut out,
                ),
                CR_NO_SUCH_DEVNODE
            );
        }
        assert!(out.is_null());
        assert!(crate::handles::close(open));
    }
}
