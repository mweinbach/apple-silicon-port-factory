use super::*;
use crate::com::ComPtr;
use crate::misc::mf::{receive_com, MFCreateProxyLocator};
use crate::misc::propsys::create_memory_property_store;
use crate::types::E_FAIL;
use std::ptr::{null, null_mut};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe fn store() -> ComPtr {
    let iid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
    receive_com(|p| create_memory_property_store(&iid, p)).unwrap()
}

unsafe fn set(store: &ComPtr, fmtid: Guid, tag: u16, bits: u64) {
    let key = PropertyKey { fmtid, pid: 0 };
    let mut pv = [0u8; 24];
    pv[..2].copy_from_slice(&tag.to_le_bytes());
    pv[8..16].copy_from_slice(&bits.to_le_bytes());
    assert_eq!(
        com_call_slot(
            store.as_ptr(),
            6,
            &key as *const _ as u64,
            pv.as_ptr() as u64,
            0
        ),
        S_OK
    );
}

unsafe fn start(locator: &ComPtr, name: &str) -> HRESULT {
    let host = wide(name);
    let url = wide(&format!("https://{name}/media"));
    com_call_slot(
        locator.as_ptr(),
        3,
        host.as_ptr() as u64,
        url.as_ptr() as u64,
        0,
    )
}

unsafe fn verify(locator: &ComPtr, expected: &str) {
    let expected = wide(expected);
    let mut chars = [0u8; 6];
    let count = chars.as_mut_ptr().add(1).cast::<u32>();
    let ptr = locator.as_ptr();
    assert_eq!(
        com_call_slot(ptr, 6, 0, count as u64, 0),
        E_NOT_SUFFICIENT_BUFFER
    );
    assert_eq!(count.read_unaligned() as usize, expected.len());
    let mut buffer = vec![0x55u8; 2 + 2 * expected.len()];
    let out = buffer.as_mut_ptr().add(1).cast::<u16>();
    count.write_unaligned(expected.len() as u32 - 1);
    assert_eq!(
        com_call_slot(ptr, 6, out as u64, count as u64, 0),
        E_NOT_SUFFICIENT_BUFFER
    );
    assert!(buffer.iter().all(|&v| v == 0x55));
    assert_eq!(com_call_slot(ptr, 6, out as u64, count as u64, 0), S_OK);
    assert_eq!(wide_vec_unaligned(out), expected[..expected.len() - 1]);
    assert_eq!((buffer[0], buffer[buffer.len() - 1]), (0x55, 0x55));
    assert_eq!((chars[0], chars[5]), (0, 0));
}

#[test]
fn manual_proxy_lookup_bypass_clone_and_failure_are_local_to_configuration() {
    unsafe {
        assert_eq!(
            crate::lookup("mf.dll", "MFCreateProxyLocator"),
            Some(MFCreateProxyLocator as *const ())
        );
        let props = store();
        set(&props, SETTINGS, 3, 1);
        set(&props, HOSTNAME, 31, wide("relay.invalid").as_ptr() as u64);
        set(&props, PORT, 3, 3128);
        set(&props, BYPASS_FOR_LOCAL, 3, 1);
        set(
            &props,
            EXCEPTIONS,
            31,
            wide("media.invalid;*.studio.invalid").as_ptr() as u64,
        );
        let locator =
            receive_com(|p| MFCreateProxyLocator(wide("HTTPS").as_ptr(), props.as_ptr(), p))
                .unwrap();
        drop(props);
        assert_eq!(
            locator.query_interface(&IID_LOCATOR).unwrap().as_ptr(),
            locator.as_ptr()
        );
        assert_eq!(
            com_call_slot(locator.as_ptr(), 4, 0, 0, 0),
            MF_E_NOT_INITIALIZED
        );
        assert_eq!(start(&locator, "cdn.invalid"), S_OK);
        verify(&locator, "relay.invalid:3128");
        let copy = receive_com(|p| com_call_slot(locator.as_ptr(), 7, p as u64, 0, 0)).unwrap();
        assert_ne!(locator.as_ptr(), copy.as_ptr());
        assert_eq!(com_call_slot(locator.as_ptr(), 4, 0, 0, 0), S_FALSE);
        verify(&copy, "relay.invalid:3128");
        for name in [
            "localhost",
            "127.0.2.3",
            "[::1]",
            "studio",
            "media.invalid",
            "a.studio.invalid",
        ] {
            assert_eq!(start(&locator, name), S_OK);
            verify(&locator, "");
        }
        assert_eq!(start(&locator, "notstudio.invalid"), S_OK);
        verify(&locator, "relay.invalid:3128");
        assert_eq!(
            com_call_slot(copy.as_ptr(), 5, E_FAIL as u32 as u64, 0, 0),
            S_OK
        );
        assert_eq!(start(&locator, "cdn.invalid"), E_FAIL);
        assert_eq!(start(&locator, "media.invalid"), S_OK);
        verify(&locator, "");
        assert_eq!(com_call_slot(copy.as_ptr(), 5, S_OK as u64, 0, 0), S_OK);
        assert_eq!(start(&locator, "cdn.invalid"), S_OK);
        verify(&locator, "relay.invalid:3128");
    }
}

#[test]
fn proxy_locator_rejects_automatic_settings_invalid_types_and_missing_endpoints() {
    unsafe {
        let props = store();
        let protocol = wide("https");
        let mut out = props.as_ptr();
        assert_eq!(
            MFCreateProxyLocator(null(), props.as_ptr(), &mut out),
            E_POINTER
        );
        assert!(out.is_null());
        assert_eq!(
            MFCreateProxyLocator(protocol.as_ptr(), props.as_ptr(), null_mut()),
            E_POINTER
        );
        assert_eq!(
            MFCreateProxyLocator(protocol.as_ptr(), null_mut(), &mut out),
            MF_E_NET_UNSUPPORTED_CONFIGURATION
        );
        for (mode, expected) in [
            (1, E_INVALIDARG),
            (2, MF_E_NET_UNSUPPORTED_CONFIGURATION),
            (3, MF_E_NET_UNSUPPORTED_CONFIGURATION),
            (4, E_INVALIDARG),
        ] {
            set(&props, SETTINGS, 3, mode);
            out = props.as_ptr();
            assert_eq!(
                MFCreateProxyLocator(protocol.as_ptr(), props.as_ptr(), &mut out),
                expected
            );
            assert!(out.is_null());
        }
        set(&props, SETTINGS, 3, 1);
        set(&props, HOSTNAME, 31, wide("relay.invalid").as_ptr() as u64);
        let invalid_port = wide("3128");
        for (tag, value) in [(3, 0), (3, 65536), (31, invalid_port.as_ptr() as u64)] {
            set(&props, PORT, tag, value);
            assert_eq!(
                MFCreateProxyLocator(protocol.as_ptr(), props.as_ptr(), &mut out),
                E_INVALIDARG
            );
        }
        set(&props, SETTINGS, 3, 0);
        assert_eq!(
            MFCreateProxyLocator(wide("rtsp").as_ptr(), props.as_ptr(), &mut out),
            MF_E_UNSUPPORTED_SCHEME
        );
        let direct =
            receive_com(|p| MFCreateProxyLocator(protocol.as_ptr(), props.as_ptr(), p)).unwrap();
        assert_eq!(start(&direct, "cdn.invalid"), S_OK);
        verify(&direct, "");
    }
}
