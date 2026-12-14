//! WinSta 10.0.17763.771 x64: RVAs 27f50 and 28220 pass a server and
//! ULONG policy ID to RPC methods 2 and 3. Only the local policy catalog
//! is available here. The service does not issue CALs.

use crate::teb::set_last_error;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{BOOL, HANDLE, ULONG};

pub unsafe extern "win64" fn ServerLicensingLoadPolicy(server: HANDLE, id: ULONG) -> BOOL {
    let status = super::licensing::change_policy_residency(server, id, true);
    set_last_error(status);
    (status == ERROR_SUCCESS) as BOOL
}

pub unsafe extern "win64" fn ServerLicensingUnloadPolicy(server: HANDLE, id: ULONG) -> BOOL {
    let status = super::licensing::change_policy_residency(server, id, false);
    set_last_error(status);
    (status == ERROR_SUCCESS) as BOOL
}

#[cfg(test)]
mod tests {
    use super::super::licensing::{
        POLICY_ID_NONE, POLICY_ID_NOT_CONFIGURED, POLICY_ID_PER_DEVICE, POLICY_ID_PER_USER,
    };
    use super::*;
    use crate::teb::last_error;
    use crate::types::err::ERROR_NOT_FOUND;
    use crate::types::{FALSE, TRUE};
    const ERROR_BUSY: u32 = 170;
    use crate::types::err::ERROR_INVALID_HANDLE;

    use crate::misc::winsta::licensing::{
        ServerLicensingClose, ServerLicensingDeactivateCurrentPolicy, ServerLicensingOpenA,
        ServerLicensingOpenW, ServerLicensingSetPolicy,
    };

    #[test]
    fn retail_licensing_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            (
                "ServerLicensingLoadPolicy",
                ServerLicensingLoadPolicy as *const (),
            ),
            (
                "ServerLicensingUnloadPolicy",
                ServerLicensingUnloadPolicy as *const (),
            ),
        ] {
            let ptr = crate::lookup("winsta.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for withheld in [
            "RemoteAssistancePrepareSystemRestore",
            "ServerGetInternetConnectorStatus",
            "WinStationActivateLicense",
            "WinStationAutoReconnect",
            "WinStationGetMachinePolicy",
            "_NWLogonQueryAdmin",
            "_WinStationBeepOpen",
            "_WinStationShadowTargetSetup",
            "_WinStationWaitForConnect",
        ] {
            let ptr = crate::lookup("winsta.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn server_licensing_load_and_unload_lifecycle() {
        unsafe {
            let h_w = ServerLicensingOpenW(std::ptr::null());
            let h_a = ServerLicensingOpenA(b"localhost\0".as_ptr());
            assert!(!h_w.is_null() && !h_a.is_null());

            // Ensure clean baseline active policy (POLICY_ID_NOT_CONFIGURED) and unloaded Per-User/Per-Device.
            let mut status = 0u32;
            assert_eq!(
                ServerLicensingSetPolicy(h_w, POLICY_ID_NOT_CONFIGURED, &mut status),
                ERROR_SUCCESS
            );
            assert_eq!(status, ERROR_SUCCESS);
            let _ = ServerLicensingUnloadPolicy(h_w, POLICY_ID_PER_USER);
            let _ = ServerLicensingUnloadPolicy(h_w, POLICY_ID_PER_DEVICE);

            // Invalid handle is rejected by both Load and Unload.
            let bogus = 0xdead_beefusize as HANDLE;
            assert_eq!(ServerLicensingLoadPolicy(bogus, POLICY_ID_PER_USER), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                ServerLicensingUnloadPolicy(bogus, POLICY_ID_PER_USER),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Unknown / NONE policy IDs are rejected with ERROR_NOT_FOUND.
            for bad_id in [POLICY_ID_NONE, 1, 9999] {
                assert_eq!(ServerLicensingLoadPolicy(h_w, bad_id), FALSE);
                assert_eq!(last_error(), ERROR_NOT_FOUND);
                assert_eq!(ServerLicensingUnloadPolicy(h_w, bad_id), FALSE);
                assert_eq!(last_error(), ERROR_NOT_FOUND);
            }

            // Unloading an unloaded valid policy fails honestly.
            assert_eq!(ServerLicensingUnloadPolicy(h_w, POLICY_ID_PER_USER), FALSE);
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            // Load Per-User policy (and verify idempotent reload across handles).
            assert_eq!(ServerLicensingLoadPolicy(h_w, POLICY_ID_PER_USER), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(ServerLicensingLoadPolicy(h_a, POLICY_ID_PER_USER), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Activate Per-User policy; unloading while active fails with ERROR_BUSY.
            assert_eq!(
                ServerLicensingSetPolicy(h_w, POLICY_ID_PER_USER, &mut status),
                ERROR_SUCCESS
            );
            assert_eq!(status, ERROR_SUCCESS);
            assert_eq!(ServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER), FALSE);
            assert_eq!(last_error(), ERROR_BUSY);

            // Deactivate Per-User policy; now unload succeeds once and fails on repeat.
            assert_eq!(ServerLicensingDeactivateCurrentPolicy(h_w), TRUE);
            assert_eq!(ServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(ServerLicensingUnloadPolicy(h_a, POLICY_ID_PER_USER), FALSE);
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            // NULL handle targets local default licensing context.
            assert_eq!(
                ServerLicensingLoadPolicy(std::ptr::null_mut(), POLICY_ID_PER_DEVICE),
                TRUE
            );
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(
                ServerLicensingSetPolicy(std::ptr::null_mut(), POLICY_ID_PER_DEVICE, &mut status),
                ERROR_SUCCESS
            );
            assert_eq!(
                ServerLicensingUnloadPolicy(std::ptr::null_mut(), POLICY_ID_PER_DEVICE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_BUSY);

            // Switch active back to POLICY_ID_NOT_CONFIGURED, then unload Per-Device.
            assert_eq!(
                ServerLicensingLoadPolicy(h_w, POLICY_ID_NOT_CONFIGURED),
                TRUE
            );
            assert_eq!(
                ServerLicensingSetPolicy(h_w, POLICY_ID_NOT_CONFIGURED, &mut status),
                ERROR_SUCCESS
            );
            assert_eq!(
                ServerLicensingUnloadPolicy(std::ptr::null_mut(), POLICY_ID_PER_DEVICE),
                TRUE
            );
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(
                ServerLicensingUnloadPolicy(std::ptr::null_mut(), POLICY_ID_PER_DEVICE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            // Closed handles are rejected.
            ServerLicensingClose(h_w);
            ServerLicensingClose(h_a);
            assert_eq!(ServerLicensingLoadPolicy(h_w, POLICY_ID_PER_USER), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                ServerLicensingUnloadPolicy(h_a, POLICY_ID_NOT_CONFIGURED),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }
}
