use super::*;
use std::ptr::{null, null_mut};

fn text() -> String {
    let gpu = primary_display_adapter();
    let id = gpu.pci_id;
    format!(
        r#"
[Version]
Signature="$Windows NT$"
Class=Display
ClassGuid={{4d36e968-e325-11ce-bfc1-08002be10318}}
Provider=%Provider%
DriverVer=01/01/1970,1.2.3.4

[Manufacturer]
%Maker%=Models,NTamd64,NTx86
Other=OtherModels,NTamd64
Foreign=X86Only,NTx86

[Models.NTamd64]
%Fallback%=Fallback,PCI\UNMATCHED,{id}
%Best%=Selected,{id},PCI\OTHER
Unrelated=Other,PCI\NOTPRESENT
Hidden=Hidden,PCI\HIDDEN
[Models.NTx86]
Wrong=Wrong,{id}
[OtherModels.NTamd64]
Another=Other,PCI\SEPARATE
[X86Only.NTx86]
OtherWrong=Other,{id}
[ControlFlags]
ExcludeFromSelect.NTamd64=PCI\HIDDEN
[Strings]
Provider="Example Provider"
Maker="Test Manufacturer"
Fallback="Compatible match"
Best="Exact match"
"#
    )
}

unsafe fn display() -> (HANDLE, [u8; 33]) {
    let set = SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
    let mut data = [0u8; 33];
    data[1] = 32;
    assert_eq!(
        SetupDiEnumDeviceInfo(set, 0, data.as_mut_ptr().add(1)),
        TRUE
    );
    (set, data)
}

unsafe fn load(set: HANDLE, data: *mut u8, kind: u32) {
    build(set, data, kind, |request, _| {
        Ok(driver_scan::fixture(&text(), request.class))
    })
    .unwrap();
}

#[test]
fn modal_selection_filters_bad_drivers_and_preserves_reentrant_changes() {
    unsafe {
        let (set, mut dev) = display();
        let d = dev.as_mut_ptr().add(1);
        load(set, d, COMPAT);
        with_params(set, d, |state| {
            state.drivers.compatible[0].flags |= DNF_BAD_DRIVER;
            Ok(())
        }).unwrap();
        dev[5..21].fill(0);
        selection::select(set, d, |_, text| {
            assert!(text.contains("Exact match") && text.contains("1 of 1"));
            Ok(true)
        }).unwrap();
        assert_eq!(&dev[5..21], &GUID_DEVCLASS_DISPLAY);
        let mut out = [0u8; 800];
        out[..4].copy_from_slice(&800u32.to_le_bytes());
        assert_eq!(SetupDiGetSelectedDriverA(set, d, out.as_mut_ptr()), TRUE);
        assert_eq!(crate::strings::from_ansi(out.as_ptr().add(16)), "Exact match");
        assert_eq!(selection::select(set, d, |_, _| {
            assert_eq!(SetupDiSetSelectedDriverA(set, d, null_mut()), TRUE);
            Ok(true)
        }), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(SetupDiGetSelectedDriverA(set, d, out.as_mut_ptr()), FALSE);
        assert_eq!(selection::select(set, d, |_, _| {
            load(set, d, COMPAT);
            Ok(true)
        }), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(SetupDiGetSelectedDriverA(set, d, out.as_mut_ptr()), FALSE);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn default_class_request_selects_an_existing_candidate_only_when_enabled() {
    unsafe {
        let (set, mut dev) = display();
        let d = dev.as_mut_ptr().add(1);
        let call: unsafe extern "win64" fn(u32, HANDLE, *mut u8) -> BOOL =
            SetupDiCallClassInstaller;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupDiCallClassInstaller"),
            Some(call as *const ())
        );
        assert_eq!(call(DIF_SELECTBESTCOMPATDRV, set, null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(call(DIF_SELECTBESTCOMPATDRV, set, d), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_COMPAT_DRIVERS);
        load(set, d, COMPAT);
        assert_eq!(call(2, set, d), FALSE); // DIF_INSTALLDEVICE
        assert_eq!(crate::teb::last_error(), ERROR_CALL_NOT_IMPLEMENTED);
        with_params(set, d, |state| {
            assert!(state.drivers.selected.is_none());
            state.flags |= DI_NODI_DEFAULTACTION;
            Ok(())
        })
        .unwrap();
        assert_eq!(call(DIF_SELECTBESTCOMPATDRV, set, d), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_DI_DO_DEFAULT);
        with_params(set, d, |state| {
            assert!(state.drivers.selected.is_none());
            state.flags &= !DI_NODI_DEFAULTACTION;
            Ok(())
        })
        .unwrap();
        assert_eq!(call(DIF_SELECTBESTCOMPATDRV, set, d), TRUE);
        let mut bytes = [0u8; 800];
        bytes[..4].copy_from_slice(&800u32.to_le_bytes());
        assert_eq!(SetupDiGetSelectedDriverA(set, d, bytes.as_mut_ptr()), TRUE);
        assert_eq!(
            crate::strings::from_ansi(bytes.as_ptr().add(16)),
            "Exact match"
        );
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn compatible_selection_uses_real_ids_and_retains_driver_private_data() {
    unsafe {
        let (set, mut dev) = display();
        let d = dev.as_mut_ptr().add(1);
        load(set, d, COMPAT);
        let mut bytes = [0xcc; 802];
        let info = bytes.as_mut_ptr().add(1);
        info.cast::<u32>().write_unaligned(800);
        let selected: unsafe extern "win64" fn(HANDLE, *mut u8, *mut u8) -> BOOL =
            SetupDiGetSelectedDriverA;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupDiGetSelectedDriverA"),
            Some(selected as *const ())
        );
        assert_eq!(selected(set, d, info), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_DRIVER_SELECTED);
        assert_eq!(SetupDiEnumDriverInfoA(set, d, COMPAT, 2, info), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
        assert_eq!(SetupDiSelectBestCompatDrv(set, d), TRUE);
        assert_eq!(selected(set, d, info), TRUE);
        assert_eq!(crate::strings::from_ansi(info.add(16)), "Exact match");
        assert_eq!(
            crate::strings::from_ansi(info.add(272)),
            "Test Manufacturer"
        );
        assert_eq!(crate::strings::from_ansi(info.add(528)), "Example Provider");
        assert_eq!(
            info.add(784).cast::<u64>().read_unaligned(),
            EPOCH_DIFF_100NS
        );
        assert_eq!(
            info.add(792).cast::<u64>().read_unaligned(),
            0x0001_0002_0003_0004
        );
        assert_eq!((bytes[0], bytes[801]), (0xcc, 0xcc));
        let mut params = [0xcc; 34];
        let p = params.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(32);
        assert_eq!(SetupDiGetDriverInstallParamsA(set, d, info, p), TRUE);
        assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 0xffff_0000);
        p.add(8)
            .cast::<u32>()
            .write_unaligned(DNF_COMPATIBLE_DRIVER | DNF_BAD_DRIVER);
        p.add(16)
            .cast::<u64>()
            .write_unaligned(0xfeed_0000_0000_cafe);
        assert_eq!(SetupDiSetDriverInstallParamsA(set, d, info, p), TRUE);
        assert_eq!(SetupDiSelectBestCompatDrv(set, d), TRUE);
        let mut wide = [0xcc; 1570];
        let w = wide.as_mut_ptr().add(1);
        w.cast::<u32>().write_unaligned(1568);
        assert_eq!(SetupDiGetSelectedDriverW(set, d, w), TRUE);
        assert_eq!(
            crate::strings::from_wide(w.add(16).cast()),
            "Compatible match"
        );
        assert_eq!((wide[0], wide[1569]), (0xcc, 0xcc));
        info.add(8).cast::<usize>().write_unaligned(0);
        assert_eq!(SetupDiSetSelectedDriverA(set, d, info), TRUE);
        assert_ne!(info.add(8).cast::<usize>().read_unaligned(), 0);
        assert_eq!(SetupDiGetSelectedDriverW(set, d, w), TRUE);
        p.add(16).cast::<usize>().write_unaligned(0);
        assert_eq!(SetupDiGetDriverInstallParamsW(set, d, w, p), TRUE);
        assert_eq!(
            p.add(16).cast::<u64>().read_unaligned(),
            0xfeed_0000_0000_cafe
        );
        assert_eq!((params[0], params[33]), (0xcc, 0xcc));
        assert_eq!(SetupDiDestroyDriverInfoList(set, d, COMPAT), TRUE);
        assert_eq!(SetupDiSetSelectedDriverA(set, d, info), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(SetupDiSelectBestCompatDrv(set, d), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_COMPAT_DRIVERS);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn driver_details_return_static_fields_and_complete_multisz_elements() {
    unsafe {
        let (set, mut dev) = display();
        let d = dev.as_mut_ptr().add(1);
        load(set, d, COMPAT);
        let mut info = [0u8; 1552];
        let i = info.as_mut_ptr();
        i.cast::<u32>().write_unaligned(1552); // SP_DRVINFO_DATA_V1_W
        assert_eq!(SetupDiEnumDriverInfoW(set, d, COMPAT, 0, i), TRUE);
        let mut need = 0;
        assert_eq!(
            SetupDiGetDriverInfoDetailW(set, d, i, null_mut(), 0, &mut need),
            TRUE
        );
        let ids = format!("PCI\\UNMATCHED\0{}\0\0", primary_display_adapter().pci_id);
        assert_eq!(need as usize, 1576 + 2 * ids.encode_utf16().count());
        let mut bytes = vec![0xcc; need as usize + 2];
        let p = bytes.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(1584);
        assert_eq!(
            SetupDiGetDriverInfoDetailW(set, d, i, p, 1584, &mut need),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(p.add(4).cast::<u64>().read_unaligned(), 123456789);
        assert_eq!(crate::strings::from_wide(p.add(32).cast()), "Fallback");
        assert_eq!(
            crate::strings::from_wide(p.add(544).cast()),
            r"P:\Inf\display.inf"
        );
        assert_eq!(p.add(1576).cast::<u16>().read_unaligned(), 0);
        assert_eq!(bytes[1585], 0xcc);
        assert_eq!(
            SetupDiGetDriverInfoDetailW(set, d, i, p, need, null_mut()),
            TRUE
        );
        let offset = "PCI\\UNMATCHED\0".len();
        assert_eq!(p.add(12).cast::<u32>().read_unaligned() as usize, offset);
        assert_eq!(
            p.add(16).cast::<u32>().read_unaligned() as usize,
            ids.len() - offset
        );
        let expected: Vec<_> = ids.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(&bytes[1577..1 + need as usize], expected);
        assert_eq!((bytes[0], bytes[1 + need as usize]), (0xcc, 0xcc));
        i.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiEnumDriverInfoA(set, d, COMPAT, 0, i), TRUE);
        p.cast::<u32>().write_unaligned(808);
        assert_eq!(
            SetupDiGetDriverInfoDetailA(set, d, i, p, need, &mut need),
            TRUE
        );
        assert_eq!(need as usize, 804 + ids.len());
        assert_eq!(&bytes[805..1 + need as usize], ids.as_bytes());
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn class_candidates_and_compatible_lists_are_scoped_and_reset_independently() {
    unsafe {
        let (set, mut dev) = display();
        let d = dev.as_mut_ptr().add(1);
        let mut install = [0u8; 320];
        let p = install.as_mut_ptr();
        p.cast::<u32>().write_unaligned(320);
        p.add(4).cast::<u32>().write_unaligned(DI_COMPAT_FROM_CLASS);
        assert_eq!(SetupDiSetDeviceInstallParamsA(set, d, p), TRUE);
        assert_eq!(SetupDiBuildDriverInfoList(set, d, COMPAT), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_CLASS_DRIVER_LIST);
        load(set, d, CLASS);
        assert_eq!(SetupDiBuildDriverInfoList(set, d, COMPAT), TRUE);
        assert_eq!(SetupDiGetDeviceInstallParamsA(set, d, p), TRUE);
        let flags = p.add(4).cast::<u32>().read_unaligned();
        assert_eq!(flags & 0x430, DI_DIDCLASS | DI_DIDCOMPAT | DI_MULTMFGS);
        let mut info = [0u8; 800];
        let i = info.as_mut_ptr();
        i.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiEnumDriverInfoA(set, d, CLASS, 4, i), FALSE);
        assert_eq!(SetupDiEnumDriverInfoA(set, d, CLASS, 3, i), TRUE);
        assert_eq!(crate::strings::from_ansi(i.add(16)), "Another");
        assert_eq!(SetupDiSetSelectedDriverA(set, null_mut(), i), FALSE);
        assert_eq!(SetupDiSetSelectedDriverA(set, d, i), TRUE);
        assert_eq!(SetupDiDestroyDriverInfoList(set, d, COMPAT), TRUE);
        assert_eq!(SetupDiGetSelectedDriverA(set, d, i), TRUE);
        assert_eq!(SetupDiDestroyDriverInfoList(set, d, CLASS), TRUE);
        assert_eq!(SetupDiGetSelectedDriverA(set, d, i), FALSE);
        assert_eq!(SetupDiGetDeviceInstallParamsA(set, d, p), TRUE);
        assert_eq!(
            p.add(4).cast::<u32>().read_unaligned(),
            DI_COMPAT_FROM_CLASS
        );
        assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        assert!(driver_scan::fixture(&text(), GUID_HIDCLASS).is_empty());
    }
}

#[test]
fn cancelling_a_search_waits_for_acknowledgement_and_preserves_the_list() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    unsafe {
        let set = SetupDiCreateDeviceInfoList(GUID_DEVCLASS_DISPLAY.as_ptr(), null_mut());
        load(set, null_mut(), CLASS);
        assert_eq!(SetupDiCancelDriverInfoSearch(set), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        let id = set as usize;
        let (ready, started) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            build(id as HANDLE, null(), CLASS, |_, stop| {
                ready.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !stop() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(Vec::new())
            })
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(SetupDiCancelDriverInfoSearch(set), TRUE);
        assert_eq!(worker.join().unwrap(), Err(ERROR_CANCELLED));
        let mut info = [0u8; 800];
        let i = info.as_mut_ptr();
        i.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiEnumDriverInfoA(set, null_mut(), CLASS, 0, i), TRUE);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn opening_a_device_inherits_the_global_class_selection_with_fresh_tokens() {
    unsafe {
        let set = SetupDiCreateDeviceInfoList(GUID_DEVCLASS_DISPLAY.as_ptr(), null_mut());
        load(set, null_mut(), CLASS);
        let mut bytes = [0u8; 800];
        let info = bytes.as_mut_ptr();
        info.cast::<u32>().write_unaligned(800);
        assert_eq!(
            SetupDiEnumDriverInfoA(set, null_mut(), CLASS, 1, info),
            TRUE
        );
        assert_eq!(SetupDiSetSelectedDriverA(set, null_mut(), info), TRUE);
        let cookie = info.add(8).cast::<u64>().read_unaligned();
        let id = crate::strings::to_wide_z(&primary_display_adapter().instance_id);
        let mut device = [0u8; 32];
        device[0] = 32;
        let d = device.as_mut_ptr();
        assert_eq!(
            SetupDiOpenDeviceInfoW(set, id.as_ptr(), null_mut(), 2, d),
            TRUE
        );
        assert_eq!(SetupDiSetSelectedDriverA(set, d, info), FALSE);
        assert_eq!(SetupDiGetSelectedDriverA(set, d, info), TRUE);
        assert_ne!(info.add(8).cast::<u64>().read_unaligned(), cookie);
        assert_eq!(crate::strings::from_ansi(info.add(16)), "Exact match");
        assert_eq!(SetupDiDestroyDriverInfoList(set, null_mut(), CLASS), TRUE);
        assert_eq!(SetupDiGetSelectedDriverA(set, d, info), TRUE);
        assert_eq!(
            SetupDiOpenDeviceInfoW(set, id.as_ptr(), null_mut(), 2, d),
            TRUE
        );
        assert_eq!(SetupDiGetSelectedDriverA(set, d, info), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_DRIVER_SELECTED);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn unsupported_search_modes_preserve_the_callers_selected_candidate() {
    unsafe {
        let (set, mut device) = display();
        let data = device.as_mut_ptr().add(1);
        load(set, data, COMPAT);
        assert_eq!(SetupDiSelectBestCompatDrv(set, data), TRUE);
        let original = with_params(set, data, |state| Ok(state.drivers.selected)).unwrap();
        for flag in [
            DI_FLAGSEX_DRIVERLIST_FROM_URL,
            DI_FLAGSEX_ALTPLATFORM_DRVSEARCH,
        ] {
            with_params(set, data, |state| {
                state.flags_ex = flag;
                Ok(())
            })
            .unwrap();
            assert_eq!(SetupDiBuildDriverInfoList(set, data, COMPAT), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(
                with_params(set, data, |state| Ok(state.drivers.selected)).unwrap(),
                original
            );
        }
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn registered_driver_search_requires_a_local_package_and_the_right_model() {
    let fields = |pid| match pid {
        5 => Some("oem3.inf".to_owned()),
        6 => Some("Selected".to_owned()),
        8 => Some(primary_display_adapter().pci_id),
        _ => None,
    };
    for missing in [5, 6, 8] {
        assert_eq!(
            Installed::registered(|pid| if pid == missing { None } else { fields(pid) }).err(),
            Some(ERROR_NOT_SUPPORTED)
        );
    }
    assert_eq!(
        Installed::registered(|_| Some(r"..\other.inf".to_owned())).err(),
        Some(ERROR_INVALID_DATA)
    );
    let models = driver_scan::fixture(&text(), GUID_DEVCLASS_DISPLAY);
    let mut package = Installed::registered(fields).unwrap();
    assert!(models.iter().all(|m| !package.matches(m)));
    package.path = models[0].source.path.clone();
    assert_eq!(models.iter().filter(|m| package.matches(m)).count(), 1);
    package.section = "Wrong".into();
    assert!(models.iter().all(|m| !package.matches(m)));
}

#[test]
fn equal_identifier_scores_use_decorated_driverver_date_then_version() {
    let text = format!(
        r#"
[Version]
Signature="$Windows NT$"
Class=Display
DriverVer=01/01/1970,9.0.0.0
[Manufacturer]
Maker=Models,NTamd64
[Models.NTamd64]
Global=Global,{id}
Recent=Recent,{id}
Newest=New,{id}
Invalid=Bad,{id}
[Recent.NT]
DriverVer=01/02/1970,2.1.0.0
[New]
DriverVer=12/30/2025,3.0.0.0
[New.NT]
DriverVer=01/01/1970,1.0.0.0
[New.NTamd64]
DriverVer=01-02-1970,2.1.1.0
[Bad]
DriverVer=1/3/2000,65535.0.0.0
"#,
        id = primary_display_adapter().pci_id
    );
    let models = driver_scan::fixture(&text, GUID_DEVCLASS_DISPLAY);
    assert_eq!(models.len(), 4);
    assert_eq!(models[0].version, 9u64 << 48);
    assert_eq!(models[3].date, 0);
    assert_eq!(models[3].version, 0);
    unsafe {
        let (set, mut info) = display();
        let data = info.as_mut_ptr().add(1);
        build(set, data, COMPAT, |_, _| Ok(models)).unwrap();
        assert_eq!(SetupDiSelectBestCompatDrv(set, data), TRUE);
        let mut bytes = [0xccu8; 802];
        let selected = bytes.as_mut_ptr().add(1);
        selected.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiGetSelectedDriverA(set, data, selected), TRUE);
        assert_eq!(crate::strings::from_ansi(selected.add(16)), "Newest");
        assert_eq!(
            selected.add(784).cast::<u64>().read_unaligned(),
            116445600000000000
        );
        assert_eq!(
            selected.add(792).cast::<u64>().read_unaligned(),
            0x0002_0001_0001_0000
        );
        assert_eq!((bytes[0], bytes[801]), (0xcc, 0xcc));
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn driver_record_and_install_parameter_bad_addresses_preserve_selection() {
    use std::ptr::{dangling, dangling_mut};
    unsafe {
        let (set, mut dev) = display();
        let data = dev.as_mut_ptr().add(1);
        load(set, data, COMPAT);
        assert_eq!(SetupDiSelectBestCompatDrv(set, data), TRUE);
        assert_eq!(
            SetupDiGetDeviceInstallParamsW(set, data, dangling_mut()),
            FALSE
        );
        assert_eq!(SetupDiSetDeviceInstallParamsA(set, data, dangling()), FALSE);
        assert_eq!(
            SetupDiSetClassInstallParamsW(set, data, dangling(), 20),
            FALSE
        );
        assert_eq!(
            SetupDiEnumDriverInfoA(set, data, COMPAT, 0, dangling_mut()),
            FALSE
        );
        assert_eq!(SetupDiSetSelectedDriverA(set, data, dangling_mut()), FALSE);
        let mut info = [0u8; 800];
        let record = info.as_mut_ptr();
        record.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiGetSelectedDriverA(set, data, record), TRUE);
        assert_eq!(crate::strings::from_ansi(record.add(16)), "Exact match");
        let mut needed = 0xff001122;
        assert_eq!(
            SetupDiGetDriverInfoDetailA(set, data, record, dangling_mut(), 4096, &mut needed),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
        assert_eq!(needed, 0xff001122);
        assert_eq!(
            SetupDiGetDriverInfoDetailA(set, data, record, null_mut(), 0, dangling_mut()),
            FALSE
        );
        assert_eq!(
            SetupDiGetDriverInstallParamsA(set, data, record, dangling_mut()),
            FALSE
        );
        assert_eq!(
            SetupDiSetDriverInstallParamsA(set, data, record, dangling()),
            FALSE
        );
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn class_wide_exclusions_apply_to_both_lists_until_explicitly_included() {
    unsafe {
        let (set, mut dev) = display();
        let data = dev.as_mut_ptr().add(1);
        for kind in [CLASS, COMPAT] {
            let mut request = Request::snapshot(set, data, kind).unwrap();
            let models = driver_scan::fixture(&text(), request.class);
            assert!(!request.candidates(models.clone()).is_empty());
            // Change the private snapshot only, leaving the registered class
            // and all other users of it alone.
            request.excluded_class = true;
            assert!(request.candidates(models.clone()).is_empty());
            request.flags_ex |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
            let drivers = request.candidates(models);
            assert!(!drivers.is_empty());
            assert!(drivers.iter().all(|d| d.flags & DNF_EXCLUDEFROMLIST != 0));
        }
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn decorated_feature_score_precedes_match_type_and_keeps_signature_unknown() {
    let text = format!(
        r#"
[Version]
Signature="$Windows NT$"
Class=Display
FeatureScore=00
[Manufacturer]
Maker=Models,NTamd64
[Models.NTamd64]
Direct=Direct,{id}
Preferred=Features,PCI\OTHER,{id}
Invalid=Malformed,{id}
[Features]
FeatureScore=01
[Features.NTamd64]
FeatureScore=%Score%
[Features.NTx86]
FeatureScore=00
[Malformed]
FeatureScore=1FF
[Strings]
Score=0xF2
"#,
        id = primary_display_adapter().pci_id
    );
    let models = driver_scan::fixture(&text, GUID_DEVCLASS_DISPLAY);
    assert_eq!(models.len(), 3);
    assert_eq!(
        (models[0].feature, models[1].feature, models[2].feature),
        (0xff, 0xf2, 0xff)
    );
    unsafe {
        let (set, mut dev) = display();
        let data = dev.as_mut_ptr().add(1);
        build(set, data, COMPAT, |_, _| Ok(models)).unwrap();
        assert_eq!(SetupDiSelectBestCompatDrv(set, data), TRUE);
        let mut info = [0u8; 800];
        let record = info.as_mut_ptr();
        record.cast::<u32>().write_unaligned(800);
        assert_eq!(SetupDiGetSelectedDriverA(set, data, record), TRUE);
        assert_eq!(crate::strings::from_ansi(record.add(16)), "Preferred");
        let mut params = [0xccu8; 34];
        let p = params.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(32);
        assert_eq!(SetupDiGetDriverInstallParamsA(set, data, record, p), TRUE);
        assert_eq!(p.add(4).cast::<u32>().read_unaligned(), 0xfff2_1000);
        assert_eq!((params[0], params[33]), (0xcc, 0xcc));
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn identifier_scores_use_ordered_lists_and_the_best_actual_match() {
    let text = r#"
[Version]
Signature="$Windows NT$"
Class=Display
[Manufacturer]
Maker=Models,NTamd64
[Models.NTamd64]
A=Install,hw1
B=Install,other,missing,hw1
C=Install,compat1
D=Install,other,missing,compat1
E=Install,compat0,hw1
F=Install,other
[Install]
FeatureScore=AB
"#;
    let models = driver_scan::fixture(text, GUID_DEVCLASS_DISPLAY);
    assert_eq!(models.len(), 6);
    unsafe {
        let (set, mut dev) = display();
        let mut request = Request::snapshot(set, dev.as_mut_ptr().add(1), COMPAT).unwrap();
        request.hardware = positions(vec!["HW0".into(), "HW1".into(), "hw1".into()]);
        request.compatible = positions(vec!["COMPAT0".into(), "COMPAT1".into()]);
        assert_eq!(request.rank(&models[0]), Some(0xffab_0001));
        assert_eq!(request.rank(&models[1]), Some(0xffab_1001));
        assert_eq!(request.rank(&models[2]), Some(0xffab_2001));
        assert_eq!(request.rank(&models[3]), Some(0xffab_3101));
        assert_eq!(request.rank(&models[4]), Some(0xffab_1001));
        assert_eq!(request.rank(&models[5]), None);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}

#[test]
fn driver_files_can_be_queued_without_driver_installation_rights() {
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::teb::last_error;
    let mut mount = TestMount::new();
    let source = format!(
        "{}\n{}",
        text(),
        r#"
[ClassInstall32]
[DestinationDirs]
DefaultDestDir=12
[Selected.NTamd64]
CopyFiles=@main.sys
Needs=Shared
[Selected.NTamd64.Interfaces]
AddInterface={c065a284-9146-4c84-81a0-af1aadad392a},port,Interface
[Interface]
CopyFiles=@interface.bin
[Shared]
CopyFiles=@aux.bin
DelFiles=Cleanup
[Cleanup]
obsolete.bin
"#
    );
    let path = mount.write("display.inf", source.as_bytes());
    let name = crate::strings::to_wide_z(&path);
    unsafe {
        let (set, mut device) = display();
        let data = device.as_mut_ptr().add(1);
        for operation in [
            SetupDiInstallDevice,
            SetupDiInstallDeviceInterfaces,
            SetupDiInstallDriverFiles,
            SetupDiRegisterCoDeviceInstallers,
        ] {
            assert_eq!(operation(set, data), FALSE);
            assert_eq!(last_error(), ERROR_NO_DRIVER_SELECTED);
        }
        let mut params = [0u8; 321];
        let p = params.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(320);
        p.add(4).cast::<u32>().write_unaligned(DI_ENUMSINGLEINF);
        std::ptr::copy_nonoverlapping(path.as_ptr(), p.add(60), path.len());
        assert_eq!(SetupDiSetDeviceInstallParamsA(set, data, p), TRUE);
        assert_eq!(SetupDiBuildDriverInfoList(set, data, COMPAT), TRUE);
        assert_eq!(SetupDiSelectBestCompatDrv(set, data), TRUE);
        for operation in [
            SetupDiInstallDevice,
            SetupDiInstallDeviceInterfaces,
            SetupDiInstallDriverFiles,
            SetupDiRegisterCoDeviceInstallers,
        ] {
            assert_eq!(operation(set, data), FALSE);
            assert_eq!(last_error(), 5);
        }
        let q = SetupOpenFileQueue();
        p.add(4).cast::<u32>().write_unaligned(DI_ENUMSINGLEINF | 8);
        p.add(40).cast::<HANDLE>().write_unaligned(q);
        assert_eq!(SetupDiSetDeviceInstallParamsA(set, data, p), TRUE);
        assert_eq!(SetupDiInstallClassW(NULL, name.as_ptr(), 8, NULL), FALSE);
        assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(SetupDiInstallClassW(NULL, name.as_ptr(), 8, q), FALSE);
        assert_eq!(last_error(), 5);
        let mut count = 42;
        assert_eq!(SetupGetFileQueueCount(q, 0, &mut count), TRUE);
        assert_eq!(count, 0);
        assert_eq!(SetupDiCallClassInstaller(0x15, set, data), TRUE);
        for (op, n) in [(0, 3), (1, 0), (2, 1)] {
            assert_eq!(SetupGetFileQueueCount(q, op, &mut count), TRUE);
            assert_eq!(count, n);
        }
        assert_eq!(SetupCloseFileQueue(q), TRUE);
        assert_eq!(SetupDiInstallDriverFiles(set, data), FALSE);
        assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
    }
}
