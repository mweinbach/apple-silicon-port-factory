use super::*;
use crate::teb::last_error;
use std::ptr::null;

#[test]
fn provider_functions_have_typed_slots_and_bounded_outputs() {
    unsafe {
        let mut bytes = [0x4au8; 130];
        let output = Guest::new(bytes.as_mut_ptr().add(1));
        let id = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        assert_eq!(WintrustLoadFunctionPointers(null(), output.ptr()), 0);
        assert_eq!(last_error(), INVALID);
        assert_eq!(WintrustLoadFunctionPointers(id.as_ptr(), output.ptr()), 0);
        assert_eq!(bytes, [0x4au8; 130]);
        output.put_u32(0, 128).unwrap();
        for action in ACTIONS {
            assert_eq!(
                WintrustLoadFunctionPointers(action.as_ptr(), output.ptr()),
                1
            );
            for (idx, pointer) in provider::utility_functions().into_iter().enumerate() {
                assert_eq!(output.pointer(8 + idx * 8), Ok(Guest(pointer)));
            }
            for (i, (_, pos)) in PROVIDERS.into_iter().enumerate() {
                let name = entries(action)[i];
                let expected = if name.is_empty() {
                    0
                } else {
                    crate::lookup("wintrust.dll", name).expect(name) as usize
                };
                assert_eq!(output.pointer(pos), Ok(Guest(expected)), "{name}");
            }
            assert_eq!(output.pointer(112), Ok(Guest(0)));
        }
        assert_eq!((bytes[0], bytes[129]), (0x4a, 0x4a));
    }
}

#[test]
fn registered_action_round_trip_does_not_bind_an_incompatible_callback() {
    unsafe {
        let id = [0x92; 16];
        let mut reg = [0u8; 201];
        let registration = Guest::new(reg.as_mut_ptr().add(1));
        assert_eq!(WintrustAddActionID(id.as_ptr(), 0, registration.ptr()), 0);
        assert_eq!(last_error(), INVALID);
        registration.put_u32(0, 200).unwrap();
        let name = to_wide_z("SoftpubInitialize");
        let dll = to_wide_z("Wintrust.dll");
        registration.put_ptr(16, Guest::new(dll.as_ptr())).unwrap();
        registration.put_ptr(24, Guest::new(name.as_ptr())).unwrap();
        // Registering an init callback in the certificate-check slot must
        // persist the metadata, but cannot be called with the wrong ABI.
        registration
            .put_ptr(16 + 4 * 24, Guest::new(dll.as_ptr()))
            .unwrap();
        registration
            .put_ptr(24 + 4 * 24, Guest::new(name.as_ptr()))
            .unwrap();
        assert_eq!(WintrustAddActionID(id.as_ptr(), 1, registration.ptr()), 0);
        assert_eq!(last_error(), INVALID);
        assert_eq!(WintrustAddActionID(id.as_ptr(), 0, registration.ptr()), 1);
        assert_eq!(last_error(), INVALID);
        assert_eq!(
            Key::open(HKLM, &action_path(id, 4), false)
                .unwrap()
                .string("$Function")
                .unwrap(),
            "SoftpubInitialize"
        );
        assert_eq!(
            callback(id, 0),
            crate::lookup("wintrust.dll", "SoftpubInitialize").map(|p| p as usize)
        );
        assert_eq!(callback(id, 4), None);
        assert_eq!(WintrustRemoveActionID(id.as_ptr()), 1);
        assert_eq!(callback(id, 0), None);
        assert_eq!(WintrustRemoveActionID(null()), 1);
        assert_eq!(last_error(), INVALID);
    }
}

#[test]
fn registered_usage_and_https_callback_data_are_owned_by_their_caller() {
    unsafe {
        let id = [0x79u8; 16];
        let mut registration = [40u64, id.as_ptr() as u64, 0, 0, 0];
        let oid = b"1.3.6.1.4.1.311.99999.202\0";
        let mut bytes = [0x89u8; 42];
        let out = Guest::new(bytes.as_mut_ptr().add(1));
        out.put_u32(0, 40).unwrap();
        let before = bytes;
        assert_eq!(
            WintrustAddDefaultForUsage(oid.as_ptr(), registration.as_ptr().cast()),
            1
        );
        assert_eq!(WintrustGetDefaultForUsage(0, oid.as_ptr(), out.ptr()), 0);
        assert_eq!(bytes, before);
        assert_eq!(WintrustGetDefaultForUsage(1, oid.as_ptr(), out.ptr()), 1);
        assert_eq!(out.read::<16>(4), Ok(id));
        assert_eq!(out.pointer(24), Ok(Guest(0)));
        assert_eq!(WintrustGetDefaultForUsage(2, oid.as_ptr(), out.ptr()), 1);
        registration[0] = 39;
        assert_eq!(
            WintrustAddDefaultForUsage(oid.as_ptr(), registration.as_ptr().cast()),
            0
        );
        Key::delete(&format!(r"{TRUST}\Usages\1.3.6.1.4.1.311.99999.202")).unwrap();
        let server = b"1.3.6.1.5.5.7.3.1\0".as_ptr();
        let client = b"1.3.6.1.5.5.7.3.2\0".as_ptr();
        assert_eq!(SoftpubLoadDefUsageCallData(client, out.ptr()), 1);
        let policy = out.pointer(24).unwrap();
        assert_eq!(policy.u32(0), Ok(24));
        assert_eq!(policy.u32(4), Ok(1));
        assert_eq!(policy.u32(8), Ok(0));
        assert_eq!(SoftpubFreeDefUsageCallData(server, out.ptr()), 0);
        assert_eq!(out.pointer(24), Ok(policy));
        assert_eq!(SoftpubFreeDefUsageCallData(client, out.ptr()), 1);
        assert_eq!(out.pointer(24), Ok(Guest(0)));
        assert_eq!(SoftpubFreeDefUsageCallData(client, out.ptr()), 0);
        assert_eq!(WintrustGetDefaultForUsage(1, server, out.ptr()), 1);
        assert_eq!(out.pointer(24).unwrap().u32(4), Ok(2));
        assert_eq!(WintrustGetDefaultForUsage(2, server, out.ptr()), 1);
        assert_eq!((bytes[0], bytes[41]), (0x89, 0x89));
    }
}
