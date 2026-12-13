//! COMBASE process, apartment and activation entry points. Win64 declarations
//! from Wine 12.0-rc2 dlls/combase/{combase.c,rpc.c,roapi.c}, include/
//! {combaseapi.h,objidlbase.idl,roregistrationapi.h} and dlls/ole32/ole2.c.
//! Copyright 2005 Juan Lang, 2005-06 Robert Shearman, 2014 Martin Storsjo,
//! 2016 Michael Müller and the Wine project authors. LGPL-2.1-or-later.
//! See Microsoft Learn CoGetCallerTID, CoDecodeProxy, CoIsHandlerConnected
//! and RoGetServerActivatableClasses for local and remote semantics.

use super::{
    current_apartment_id, interface, ole32, read_hstring_header, ApartmentId,
    IID_IActivationFactory, CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED, REGDB_E_CLASSNOTREG,
};
use crate::com::Guid;
use crate::misc::oleaut32::marshal::check;
use crate::misc::rpcrt4::registered_proxy_connected;
use crate::types::*;
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const RPC_E_INVALID_IPID: HRESULT = 0x8001_0113u32 as HRESULT;

static ALLOWED_UNMARSHALERS: LazyLock<Mutex<HashSet<Guid>>> = LazyLock::new(Default::default);

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn is_unmarshaler_allowed(clsid: &Guid) -> bool {
    ALLOWED_UNMARSHALERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(clsid)
}

// combaseapi.h / Microsoft Learn CoAllowUnmarshalerCLSID.
// Tracks process-local allowed unmarshaler CLSIDs without accessing host policy.
pub unsafe extern "win64" fn CoAllowUnmarshalerCLSID(clsid: *const Guid) -> HRESULT {
    if check(clsid.cast(), 16, false).is_err() {
        return E_INVALIDARG;
    }
    let id = clsid.read_unaligned();
    let mut allowed = ALLOWED_UNMARSHALERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if allowed.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    allowed.insert(id);
    S_OK
}

// objbase.h / Microsoft Learn CoGetSystemSecurityPermissions.
// Synthesizes a valid self-relative local SECURITY_DESCRIPTOR allocated via
// LocalAlloc (caller frees with LocalFree) for COMSD 0..=3 without reading host
// machine DCOM registry keys.
pub unsafe extern "win64" fn CoGetSystemSecurityPermissions(
    com_sd_type: u32,
    pp_sd: *mut *mut c_void,
) -> HRESULT {
    if check(pp_sd.cast(), 8, true).is_err() {
        return E_INVALIDARG;
    }
    pp_sd.write_unaligned(null_mut());
    let sddl = match com_sd_type {
        // SD_LAUNCHPERMISSIONS: COM_RIGHTS_EXECUTE | EXECUTE_LOCAL | ACTIVATE_LOCAL (0xb)
        0 => "O:BAG:BAD:(A;;0xb;;;BA)(A;;0xb;;;SY)(A;;0xb;;;IU)",
        // SD_ACCESSPERMISSIONS: COM_RIGHTS_EXECUTE | EXECUTE_LOCAL (0x3)
        1 => "O:BAG:BAD:(A;;0x3;;;PS)(A;;0x3;;;SY)(A;;0x3;;;BA)",
        // SD_LAUNCHRESTRICTIONS
        2 => "O:BAG:BAD:(A;;0xb;;;WD)(A;;0x1f;;;BA)",
        // SD_ACCESSRESTRICTIONS
        3 => "O:BAG:BAD:(A;;0x3;;;WD)(A;;0x7;;;BA)",
        _ => return E_INVALIDARG,
    };
    let wide = crate::strings::to_wide_z(sddl);
    let mut sd = null_mut();
    if crate::advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(
        wide.as_ptr(),
        1,
        &mut sd,
        null_mut(),
    ) == FALSE
        || sd.is_null()
    {
        return E_OUTOFMEMORY;
    }
    pp_sd.write_unaligned(sd);
    S_OK
}

pub unsafe extern "win64" fn CoGetCallerTID(thread: *mut u32) -> HRESULT {
    if check(thread.cast(), 4, true).is_err() {
        return E_POINTER;
    }
    // All callers hosted by the local COM dispatcher are in this process.
    // Microsoft specifies zero for an MTA, including an implicit MTA.
    let id = match current_apartment_id() {
        Some(ApartmentId::Sta(_)) => crate::teb::thread_id(),
        Some(ApartmentId::Mta(_)) => 0,
        None => return CO_E_NOTINITIALIZED,
    };
    thread.write_unaligned(id);
    S_OK
}

pub unsafe extern "win64" fn CoIsHandlerConnected(object: *mut c_void) -> BOOL {
    if let Some(connected) = registered_proxy_connected(object as usize) {
        return connected as BOOL;
    }
    // For an in-process object there is no channel to disconnect. Reject
    // invalid objects before accepting the local IUnknown contract.
    (0..3).all(|slot| interface::method(object, slot).is_ok()) as BOOL
}

pub unsafe extern "win64" fn CoDecodeProxy(
    client_pid: u32,
    address: u64,
    server_info: *mut c_void,
) -> HRESULT {
    // ServerInformation contains two DWORDs and a UINT64. Never treat the
    // client-supplied number as a native object or inspect another process.
    if check(server_info.cast(), 16, true).is_err() {
        return E_POINTER;
    }
    if client_pid != std::process::id() {
        return E_ACCESSDENIED;
    }
    if registered_proxy_connected(address as usize) != Some(true) {
        return RPC_E_INVALID_IPID;
    }
    // A channel attached to a local IRpcProxyBuffer has no trusted server
    // endpoint metadata. Returning its address as the server would be wrong.
    log::warn!("CoDecodeProxy cannot resolve a guest channel to server process metadata");
    E_NOTIMPL
}

pub unsafe extern "win64" fn CoIsOle1Class(clsid: *const Guid) -> BOOL {
    if check(clsid.cast(), 16, false).is_err() {
        return FALSE;
    }
    let id = clsid.read_unaligned();
    // Known legacy OLE 1 IDs from the OLE1 table in LibreOffice's
    // filter/source/msfilter/msdffimp.cxx. Check the entire COM GUID suffix
    // and preserve the gap in the assigned range.
    (id.d2 == 0
        && id.d3 == 0
        && id.d4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        && matches!(id.d1, 0x0003_0000..=0x0003_0023 | 0x0003_0025..=0x0003_0036 | 0x0004_3ad2))
        as BOOL
}

// The Wine entry points accept WOW thunk state, not CoInitializeEx flags.
// The Win64 runtime has no 16-bit task or thunk table. Do not claim to have
// initialized one or change the caller's apartment on failure.
pub unsafe extern "win64" fn CoInitializeWOW(x: u32, y: u32) -> HRESULT {
    log::warn!("CoInitializeWOW({x:#x}, {y:#x}) requires a WOW16 task");
    CO_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn OleInitializeWOW(x: u32, y: u32) -> HRESULT {
    log::warn!("OleInitializeWOW({x:#x}, {y:#x}) requires a WOW16 task");
    CO_E_NOT_SUPPORTED
}

// The private state selectors have no defined successful result in Wine
// 12. Match its E_NOTIMPL without inventing a bitfield or rewriting outputs.
// A GUID passed by value in the Win64 ABI is an indirect 16-byte argument.
pub unsafe extern "win64" fn CoGetActivationState(
    class: *const Guid,
    selector: u32,
    state: *mut u32,
) -> HRESULT {
    if check(class.cast(), 16, false).is_err() || check(state.cast(), 4, true).is_err() {
        return E_POINTER;
    }
    log::warn!("CoGetActivationState unsupported activation selector {selector:#x}");
    E_NOTIMPL
}

pub unsafe extern "win64" fn CoGetCallState(selector: i32, state: *mut u32) -> HRESULT {
    if check(state.cast(), 4, true).is_err() {
        return E_POINTER;
    }
    log::warn!("CoGetCallState unsupported call selector {selector:#x}");
    E_NOTIMPL
}

// A guest HSTRING can be an unaligned reference to caller-owned characters.
// A runtime name cannot be empty or contain an embedded U+0000.
pub(super) unsafe fn runtime_name(name: usize) -> Result<String, HRESULT> {
    if name == 0 || check(name as *const u8, size_of::<super::HstringHeader>(), false).is_err() {
        return Err(E_INVALIDARG);
    }
    let h = read_hstring_header(name);
    if h.length == 0 || check(h.str_ptr.cast(), h.length as usize * 2, false).is_err() {
        return Err(E_INVALIDARG);
    }
    let mut units = Vec::new();
    units
        .try_reserve_exact(h.length as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    for i in 0..h.length as usize {
        let ch = h.str_ptr.add(i).read_unaligned();
        if ch == 0 {
            return Err(E_INVALIDARG);
        }
        units.push(ch);
    }
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    class: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if check(factory.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    factory.write_unaligned(null_mut());
    let name = match runtime_name(class) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    // Resolve only our built-in Foundation factories. Calling the global
    // RoGetActivationFactory resolver here can recursively load this DLL
    // or return an unrelated server's factory.
    match name.as_str() {
        "Windows.Foundation.PropertyValue" => {
            ole32::create_property_value_factory(&IID_IActivationFactory, factory)
        }
        "Windows.Foundation.Uri" => ole32::create_uri_factory(&IID_IActivationFactory, factory),
        _ => REGDB_E_CLASSNOTREG,
    }
}

pub unsafe extern "win64" fn RoGetServerActivatableClasses(
    server: usize,
    classes: *mut *mut usize,
    count: *mut u32,
) -> HRESULT {
    if check(classes.cast(), 8, true).is_err() || check(count.cast(), 4, true).is_err() {
        return E_POINTER;
    }
    let name = match runtime_name(server) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    classes.write_unaligned(null_mut());
    count.write_unaligned(0);
    // A package EXE server registration is distinct from callback or DLL
    // factories. This runtime exposes no package server registrations.
    log::debug!("No package registration for WinRT server {name:?}");
    REGDB_E_CLASSNOTREG
}

// Wine 12 dlls/combase/roapi.c routes both entries to the noncontinuable
// default fail-fast exception. The stowed-information array is opaque here.
pub unsafe extern "win64" fn RoFailFastWithErrorContext(hr: HRESULT) -> ! {
    log::error!("RoFailFastWithErrorContext({hr:#x})");
    super::error::report_capture(hr);
    crate::kernel32::process::RaiseFailFastException(null_mut(), null_mut(), 0)
}

pub unsafe extern "win64" fn RoFailFastWithErrorContextInternal(
    hr: HRESULT,
    exception_count: u32,
    _information: *const c_void,
) -> ! {
    log::error!("RoFailFastWithErrorContextInternal({hr:#x}, {exception_count} exceptions)");
    super::error::report_capture(hr);
    crate::kernel32::process::RaiseFailFastException(null_mut(), null_mut(), 0)
}

pub unsafe extern "win64" fn RoFailFastWithErrorContextInternal2(
    hr: HRESULT,
    exception_count: u32,
    _information: *const c_void,
) -> ! {
    log::error!("RoFailFastWithErrorContextInternal2({hr:#x}, {exception_count} exceptions)");
    super::error::report_capture(hr);
    crate::kernel32::process::RaiseFailFastException(null_mut(), null_mut(), 0)
}

// combaseapi.h. Only the default STA and MTA contexts exist here. Per
// CoDisconnectContext these contexts are never disconnectable. Do not
// revoke unrelated standard marshal packets in a process-wide apartment.
pub unsafe extern "win64" fn CoDisconnectContext(_timeout: u32) -> HRESULT {
    if super::current_context_token().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    CO_E_NOT_SUPPORTED
}

pub unsafe extern "win64" fn CoInvalidateRemoteMachineBindings(machine: LPCWSTR) -> HRESULT {
    const CO_S_MACHINENAMENOTFOUND: HRESULT = 0x0008_0013;
    if check(machine.cast(), 2, false).is_err() {
        return E_INVALIDARG;
    }
    if crate::misc::shell32::IsUserAnAdmin() == FALSE {
        return E_ACCESSDENIED;
    }
    // The local activation path never acquires remote SCM binding
    // handles. This status covers both no matching host and purge-all
    // against an empty cache. No DNS or remote service call is needed.
    CO_S_MACHINENAMENOTFOUND
}

pub unsafe extern "win64" fn CoQueryAuthenticationServices(
    count: *mut u32,
    services: *mut *mut c_void,
) -> HRESULT {
    if check(count.cast(), 4, true).is_err() || check(services.cast(), 8, true).is_err() {
        return E_INVALIDARG;
    }
    // No RPC authentication service is registered by the local COM
    // runtime. The system-wide security package list is a different query.
    count.write_unaligned(0);
    services.write_unaligned(null_mut());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, guid, IID_IUnknown};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};
    use std::ptr::null;

    #[test]
    fn caller_and_handler_queries_use_registered_local_state() {
        std::thread::spawn(|| unsafe {
            let mut bytes = [0x55u8; 6];
            let tid = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(CoGetCallerTID(null_mut()), E_POINTER);
            for model in [2u32, 0] {
                assert_eq!(ole32::CoInitializeEx(null_mut(), model), S_OK);
                assert_eq!(CoGetCallerTID(tid), S_OK);
                let expected = if model == 2 {
                    crate::teb::thread_id()
                } else {
                    0
                };
                assert_eq!(tid.read_unaligned(), expected);
                let mut context = null_mut();
                assert_eq!(ole32::CoGetObjectContext(&IID_IUnknown, &mut context), S_OK);
                assert_eq!(CoIsHandlerConnected(context), TRUE);
                let mut info = [0x55u8; 16];
                assert_eq!(
                    CoDecodeProxy(std::process::id(), context as u64, info.as_mut_ptr().cast()),
                    RPC_E_INVALID_IPID
                );
                assert_eq!(
                    CoDecodeProxy(0, context as u64, info.as_mut_ptr().cast()),
                    E_ACCESSDENIED
                );
                assert_eq!(info, [0x55; 16]);
                com_call_release(context);
                ole32::CoUninitialize();
            }
            assert_eq!((bytes[0], bytes[5]), (0x55, 0x55));
            assert_eq!(CoIsHandlerConnected(null_mut()), FALSE);
            assert_eq!(CoIsHandlerConnected(1usize as *mut c_void), FALSE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn legacy_class_recognition_checks_the_com_guid_suffix() {
        unsafe {
            let mut id = guid("0003000c-0000-0000-c000-000000000046");
            assert_eq!(CoIsOle1Class(&id), TRUE);
            id.d2 = 1;
            assert_eq!(CoIsOle1Class(&id), FALSE);
            assert_eq!(CoIsOle1Class(&IID_IUnknown), FALSE);
            assert_eq!(CoIsOle1Class(null()), FALSE);
            let mut state = 0xcccc_cccc;
            assert_eq!(CoGetCallState(-1, &mut state), E_NOTIMPL);
            assert_eq!(CoGetActivationState(&id, 0, &mut state), E_NOTIMPL);
            assert_eq!(CoGetActivationState(null(), 0, &mut state), E_POINTER);
            assert_eq!(state, 0xcccc_cccc);
            assert_eq!(CoInitializeWOW(0, 0), CO_E_NOT_SUPPORTED);
            assert_eq!(OleInitializeWOW(0, 0), CO_E_NOT_SUPPORTED);
        }
    }

    #[test]
    fn foundation_factories_are_distinct_from_package_servers() {
        unsafe {
            let mut out = null_mut();
            assert_eq!(DllGetActivationFactory(0, &mut out), E_INVALIDARG);
            for name in [
                "Windows.Foundation.Uri",
                "Windows.Foundation.PropertyValue",
                "Missing.Local.Server",
            ] {
                let class = rust_to_hstring(name).unwrap();
                let mut array = 0x123usize as *mut usize;
                let mut count = 1;
                assert_eq!(
                    RoGetServerActivatableClasses(class, &mut array, null_mut()),
                    E_POINTER
                );
                assert_eq!(array as usize, 0x123);
                assert_eq!(
                    RoGetServerActivatableClasses(class, &mut array, &mut count),
                    REGDB_E_CLASSNOTREG
                );
                assert!(array.is_null());
                assert_eq!(count, 0);
                if name.starts_with("Windows.Foundation.") {
                    assert_eq!(DllGetActivationFactory(class, &mut out), S_OK);
                    assert!(!out.is_null());
                    assert_eq!(com_call_release(out), 0);
                } else {
                    assert_eq!(
                        DllGetActivationFactory(class, &mut out),
                        REGDB_E_CLASSNOTREG
                    );
                    assert!(out.is_null());
                }
                WindowsDeleteString(class);
            }
        }
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn ro_fail_fast_terminates_only_the_child_with_the_default_status() {
        const CHILD: &str = "WIN32_RT_TEST_RO_FAIL_FAST_CHILD";
        if let Ok(mode) = std::env::var(CHILD) {
            assert_eq!(std::env::var("PORT_EXIT_CODE_FD").unwrap(), "1");
            crate::process::init_exit_code_channel();
            crate::process::register_exit_hook(|| std::process::exit(97));
            unsafe {
                if mode == "direct" {
                    RoFailFastWithErrorContext(E_INVALIDARG)
                }
                if mode == "internal" {
                    RoFailFastWithErrorContextInternal(E_INVALIDARG, 0, null())
                }
                RoFailFastWithErrorContextInternal2(E_INVALIDARG, 0, null())
            }
        }
        let exe = std::env::current_exe().unwrap();
        let test = std::thread::current().name().unwrap().to_owned();
        for mode in ["direct", "internal", "extended"] {
            let child = std::process::Command::new(&exe)
                .arg("--exact")
                .arg(&test)
                .env(CHILD, mode)
                .env("PORT_EXIT_CODE_FD", "1")
                .output()
                .unwrap();
            let status = 0xc000_0602u32;
            assert_eq!(
                child.status.code(),
                Some(crate::process::posix_exit_code(status))
            );
            assert!(child.stdout.ends_with(&status.to_le_bytes()));
        }
    }

    #[test]
    fn local_context_has_no_remote_bindings_or_registered_auth_services() {
        std::thread::spawn(|| unsafe {
            let mut count = 0x1234;
            let mut services = 1usize as *mut c_void;
            assert_eq!(
                CoQueryAuthenticationServices(&mut count, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(count, 0x1234);
            assert_eq!(
                CoQueryAuthenticationServices(null_mut(), &mut services),
                E_INVALIDARG
            );
            assert_eq!(services as usize, 1);
            assert_eq!(
                CoQueryAuthenticationServices(&mut count, &mut services),
                S_OK
            );
            assert_eq!(count, 0);
            assert!(services.is_null());
            assert_eq!(
                crate::lookup("ole32.dll", "CoQueryAuthenticationServices"),
                Some(CoQueryAuthenticationServices as *const ())
            );
            assert_eq!(CoInvalidateRemoteMachineBindings(null()), E_INVALIDARG);
            assert_eq!(CoInvalidateRemoteMachineBindings([0u16].as_ptr()), 0x80013);
            assert_eq!(CoDisconnectContext(0), CO_E_NOTINITIALIZED);
            assert_eq!(ole32::CoInitializeEx(null_mut(), 2), S_OK);
            assert_eq!(CoDisconnectContext(u32::MAX), CO_E_NOT_SUPPORTED);
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn allow_unmarshaler_and_system_security_permissions_validate_inputs() {
        unsafe {
            assert_eq!(CoAllowUnmarshalerCLSID(null()), E_INVALIDARG);
            let mut raw_guid = [0x55u8; 18];
            let id = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let slot = raw_guid.as_mut_ptr().add(1).cast::<Guid>();
            slot.write_unaligned(id);
            assert_eq!(CoAllowUnmarshalerCLSID(slot), S_OK);
            assert!(is_unmarshaler_allowed(&id));
            assert_eq!(CoAllowUnmarshalerCLSID(slot), S_OK);
            assert_eq!((raw_guid[0], raw_guid[17]), (0x55, 0x55));

            assert_eq!(CoGetSystemSecurityPermissions(0, null_mut()), E_INVALIDARG);
            let mut raw_sd = [0xa5u8; 10];
            let sd_out = raw_sd.as_mut_ptr().add(1).cast::<*mut c_void>();
            sd_out.write_unaligned(0x123usize as *mut c_void);
            assert_eq!(CoGetSystemSecurityPermissions(4, sd_out), E_INVALIDARG);
            assert!(sd_out.read_unaligned().is_null());
            for kind in 0..=3u32 {
                assert_eq!(CoGetSystemSecurityPermissions(kind, sd_out), S_OK);
                let sd = sd_out.read_unaligned();
                assert!(!sd.is_null());
                assert_eq!(crate::advapi32::IsValidSecurityDescriptor(sd.cast()), TRUE);
                assert!(crate::kernel32::memory::LocalFree(sd).is_null());
            }
            assert_eq!((raw_sd[0], raw_sd[9]), (0xa5, 0xa5));
        }
    }
}
