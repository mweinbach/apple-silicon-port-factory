//! Cross-check the source-scanned catalog against the actual builtin registry.
//! This also exercises API-set canonicalization and the ordinal lookup path.
use std::collections::BTreeSet;
use win32_rt::{builtin_dlls, lookup, lookup_ordinal};

#[test]
fn catalog_names_and_ordinals_resolve_to_the_same_exports() {
    let catalog = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db/win32_apis.tsv"),
    )
    .unwrap();
    let mut names = BTreeSet::new();
    let mut runtime_names = BTreeSet::new();
    let mut catalog_exceptions = BTreeSet::new();
    let mut runtime_exceptions = BTreeSet::new();
    let mut errors = BTreeSet::new();
    let mut catalog_ordinals = BTreeSet::new();
    let mut runtime_ordinals = BTreeSet::new();
    let mut owned_slots = BTreeSet::new();
    for row in catalog.lines().skip(1) {
        let mut columns = row.split('\t');
        let dll = columns.next().unwrap();
        let name = columns.next().unwrap();
        let ordinal = columns.next().unwrap();
        let kind = columns.nth(1).unwrap();
        let provider = columns.next().unwrap();
        if provider == "win32_rt::wine_unavailable::raise" {
            assert_eq!(kind, "stub", "wrong exception classification for {dll}!{name}");
            catalog_exceptions.insert((dll, name));
        }
        names.insert((dll, name));
        if let Ok(slot) = ordinal.parse::<u16>() {
            if port_manifest::dll_map::ordinal_only_key(name, Some(slot)) {
                catalog_ordinals.insert((dll, slot, name));
                if lookup(dll, name).is_some() || lookup_ordinal(dll, slot).is_none() {
                    errors.insert(format!("ordinal-only binding {dll}!#{slot}"));
                }
                continue;
            }
        }
        let Some(ptr) = lookup(dll, name) else {
            errors.insert(format!("missing export {dll}!{name}"));
            continue;
        };
        if ordinal != "-" {
            let ordinal = ordinal.parse::<u16>().unwrap();
            catalog_ordinals.insert((dll, ordinal, name));
            if lookup_ordinal(dll, ordinal) != Some(ptr) {
                errors.insert(format!("wrong ordinal {dll}!{name} #{ordinal}"));
            }
        }
    }
    for dll in builtin_dlls() {
        for &(ordinal, name) in dll.ordinals {
            runtime_ordinals.insert((dll.name, ordinal, name));
            if !owned_slots.insert((dll.name, ordinal)) {
                errors.insert(format!("duplicate ordinal {}!{name} #{ordinal}", dll.name));
            }
        }
        for export in dll.exports {
            if !runtime_names.insert((dll.name, export.name)) {
                errors.insert(format!("duplicate entry {}!{}", dll.name, export.name));
            }
            // A removed declaration can still resolve through a forward or
            // an anonymous slot. Check its final address against the catalog.
            if win32_rt::is_wine_stub(export.ptr.0) {
                runtime_exceptions.insert((dll.name, export.name));
            }
            let resolved = if dll.is_ordinal_only(export.name) {
                let slot = export.name[1..].parse::<u16>().unwrap();
                lookup_ordinal(dll.name, slot)
            } else {
                lookup(dll.name, export.name)
            };
            if resolved != Some(export.ptr.0) || export.ptr.0.is_null() {
                errors.insert(format!("unreachable {}!{}", dll.name, export.name));
            }
        }
    }
    // The checked-in catalog describes a stock Windows runtime. Require
    // exactly the reviewed additional names in feature-enabled builds.
    #[cfg(feature = "wine-extensions")]
    for &pair in port_manifest::wine::EXTENSIONS {
        assert!(names.insert(pair), "optional extension in default catalog {pair:?}");
    }
    for &(dll, name) in catalog_exceptions.symmetric_difference(&runtime_exceptions) {
        errors.insert(format!("Wine exception route mismatch {dll}!{name}"));
    }
    for &(dll, name) in names.symmetric_difference(&runtime_names) {
        errors.insert(format!("name table mismatch {dll}!{name}"));
    }
    for &(dll, ordinal, name) in catalog_ordinals.symmetric_difference(&runtime_ordinals) {
        errors.insert(format!("ordinal table mismatch {dll}!{name} #{ordinal}"));
    }
    assert!(
        errors.is_empty(),
        "{} registry discrepancies\n{}",
        errors.len(),
        errors.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn os_mode_names_preserve_win64_entries_and_exclude_data() {
    let module = win32_rt::find_builtin("ucrtbase.dll").unwrap();
    for export in module.exports {
        let Some(base) = export.name.strip_prefix("_o_") else { continue };
        // These two pre-existing entries are functions with their own
        // call sites. The remaining OS-mode exports are pointer aliases.
        if matches!(base, "_purecall" | "__std_type_info_destroy_list") {
            assert!(lookup(module.name, base).is_some());
            continue;
        }
        let base = if base == "mbsnbcmp_l" { "_mbsnbcmp_l" } else { base };
        let entry = lookup(module.name, base).unwrap_or_else(|| panic!("no target for {}", export.name));
        assert_eq!(export.ptr.0, entry, "different OS-mode ABI for {}", export.name);
        assert_eq!(lookup("api-ms-win-crt-private-l1-1-0.dll", export.name), Some(entry));
        assert!(lookup("msvcrt.dll", export.name).is_none());
    }
    for name in ["_o__wctype", "_o__mbcasemap", "_o___dcrt_initial_narrow_environment", "_o__o_free"] {
        assert_eq!(lookup(module.name, name), None);
    }
}

#[test]
fn documented_pe_forwards_are_distinct_from_compatibility_lookups() {
    let ntdll = win32_rt::find_builtin("ntdll.dll").unwrap();
    let mut entries = ntdll.image_exports().filter(|e| e.name == "RtlPcToFileHeader");
    let symbol = entries.next().unwrap();
    assert_eq!(lookup("ntdll.dll", symbol.name), Some(symbol.ptr.0));
    assert!(entries.next().is_none());

    let kernel32 = win32_rt::find_builtin("kernel32.dll").unwrap();
    for name in ["__C_specific_handler", "_local_unwind"] {
        let target = lookup("ntdll.dll", name).unwrap();
        let mut matches = kernel32.image_exports().filter(|entry| entry.name == name);
        assert_eq!(matches.next().unwrap().ptr.0, target);
        assert!(matches.next().is_none());
        assert_eq!(lookup("kernel32.dll", name), Some(target));
    }
    // NTDLL-only compatibility fallback must not leak into Kernel32's PE.
    assert!(lookup("kernel32.dll", "NtAllocateVirtualMemory").is_some());
    assert!(!kernel32.image_exports().any(|e| e.name == "NtAllocateVirtualMemory"));

    let msvcrt = win32_rt::find_builtin("msvcrt.dll").unwrap();
    assert!(!msvcrt.image_exports().any(|e| e.name == "expm1"));
    assert_eq!(lookup("msvcrt.dll", "expm1"), lookup("ucrtbase.dll", "expm1"));
    for symbol in ["_except1", "__CxxFrameHandler4", "__conio_common_vcscanf"] {
        assert!(lookup("ucrtbase.dll", symbol).is_some());
        assert!(lookup("msvcrt.dll", symbol).is_none());
    }
}

#[test]
fn legacy_crt_imports_and_synthetic_images_share_the_reviewed_names() {
    use port_manifest::crt_forwards;
    for dll in ["msvcr80.dll", "msvcr90.dll", "msvcr100.dll", "msvcr110.dll"] {
        let module = win32_rt::find_builtin(dll).unwrap();
        assert_eq!(module.name, dll);
        let mut seen = BTreeSet::new();
        for export in module.image_exports() {
            assert!(seen.insert(export.name), "duplicate {dll}!{}", export.name);
            assert_eq!(lookup(dll, export.name), Some(export.ptr.0));
        }
        let mut expected = module.exports.len();
        for symbol in crt_forwards::names(dll) {
            expected += 1;
            let target = lookup(crt_forwards::TARGET, symbol)
                .unwrap_or_else(|| panic!("missing VC12 target for {dll}!{symbol}"));
            assert!(seen.contains(symbol), "missing image export {dll}!{symbol}");
            assert_eq!(lookup(dll, symbol), Some(target));
        }
        assert_eq!(seen.len(), expected);
        assert_eq!(lookup_ordinal(dll, 1), None);
    }
    assert!(lookup("msvcr80.dll", "__crtCapturePreviousContext").is_none());
    assert!(lookup("msvcr110.dll", "__crtCapturePreviousContext").is_some());
    for symbol in ["__pioinfo", "__badioinfo"] {
        let legacy = lookup("msvcrt.dll", symbol).unwrap();
        let newer = lookup("msvcr120.dll", symbol).unwrap();
        assert_ne!(legacy, newer);
        for dll in ["msvcr70.dll", "msvcr71.dll", "msvcrtd.dll", "msvcrt40.dll"] {
            assert_eq!(lookup(dll, symbol), Some(legacy));
        }
        for dll in ["msvcr80.dll", "msvcr90.dll", "msvcr100.dll", "msvcr110.dll"] {
            assert_eq!(lookup(dll, symbol), Some(newer));
        }
    }
}

#[test]
fn versioned_dll_slots_keep_their_own_call_shapes() {
    for (dll, slot, symbol) in [
        ("wsock32", 10, "inet_addr"),
        ("wsock32", 11, "inet_ntoa"),
        ("wsock32", 12, "ioctlsocket"),
        ("wsock32", 1142, "GetAcceptExSockaddrs"),
        ("ws2_32", 10, "ioctlsocket"),
        ("ws2_32", 11, "inet_addr"),
        ("ws2_32", 12, "inet_ntoa"),
        ("ws2_32", 7, "getsockopt"),
        ("odbccu32", 4, "SQLBindCol"),
        ("odbccu32", 5, "SQLCancel"),
        ("odbc32", 6, "SQLColAttributes"),
        ("xaudio2_8", 5, "X3DAudioCalculate"),
        ("xaudio2_8", 6, "X3DAudioInitialize"),
        ("xaudio2_9", 5, "X3DAudioCalculate"),
        ("xaudio2_9", 6, "X3DAudioInitialize"),
        ("xaudio2_9redist", 5, "X3DAudioInitialize"),
        ("xaudio2_9redist", 6, "X3DAudioCalculate"),
    ] {
        let named = lookup(dll, symbol).expect(symbol);
        assert_eq!(lookup_ordinal(dll, slot), Some(named), "{dll}!#{slot}");
    }
    for slot in [10, 11, 12, 1142] {
        assert_ne!(lookup_ordinal("wsock32", slot), lookup_ordinal("ws2_32", slot));
    }
    // ODBCCU32 owns a Wine exception here, never ODBC32's SQLColAttributes.
    let release = lookup("odbccu32", "ReleaseCLStmtResources").unwrap();
    assert!(win32_rt::is_wine_stub(release));
    assert_eq!(lookup_ordinal("odbccu32", 6), Some(release));
    assert_ne!(lookup_ordinal("odbc32", 6), Some(release));
    assert!(lookup("odbccu32", "SQLColAttributes").is_none());
    assert!(lookup("wsock32", "WSASocketW").is_none());
    assert!(lookup("kernelbase", "NtAllocateVirtualMemory").is_none());
    assert!(lookup("ntdll", "NtAllocateVirtualMemory").is_some());
    assert_eq!(lookup("kernelbase", "WaitOnAddress"), lookup("kernel32", "WaitOnAddress"));
    assert!(lookup("kernelbase", "WaitOnAddress").is_some());
}

#[test]
fn d3dx_sdk_images_include_exactly_their_local_entries_and_named_forwards() {
    use port_manifest::d3dx_forwards;
    for (series, first, check, expected) in [
        (9, 24, "D3DXCheckVersion", 6_000),
        (10, 33, "D3DX10CheckVersion", 1_709),
        (11, 42, "D3DX11CheckVersion", 43),
    ] {
        let mut count = 0;
        let latest = format!("d3dx{series}_43.dll");
        for sdk in first..43 {
            let dll = format!("d3dx{series}_{sdk}.dll");
            let module = win32_rt::find_builtin(&dll).unwrap();
            assert_eq!(module.name, dll);
            assert_eq!(d3dx_forwards::provider(&dll, check), None);
            assert!(module.exports.iter().any(|e| e.name == check));
            if series == 9 {
                // SDKs 24 through 42 share the SDK 43 animation provider.
                let name = "D3DXCreateCompressedAnimationSet";
                assert_eq!(d3dx_forwards::provider(&dll, name), Some(latest.as_str()));
                assert!(!win32_rt::is_wine_stub(lookup(&dll, name).unwrap()));
            }
            let mut image = BTreeSet::new();
            for entry in module.image_exports() {
                assert!(image.insert(entry.name), "duplicate {dll}!{}", entry.name);
                assert_eq!(lookup(&dll, entry.name), Some(entry.ptr.0));
            }
            for (provider, name) in d3dx_forwards::names(&dll) {
                assert_eq!(provider, latest);
                assert_eq!(d3dx_forwards::provider(&dll, name), Some(provider));
                assert!(image.contains(name), "{dll}!{name}");
                assert_eq!(lookup(&dll, name), lookup(provider, name));
                count += 1;
            }
            assert_eq!(image.len(), module.exports.len() + d3dx_forwards::names(&dll).count());
        }
        assert_eq!(count, expected, "D3DX{series} SDK forwards");
    }
    for dll in ["d3dx9_23.dll", "d3dx9_43.dll", "d3dx10_32.dll", "d3dx11_41.dll"] {
        assert_eq!(d3dx_forwards::names(dll).count(), 0);
    }
}

#[test]
fn installer_queries_and_records_use_their_win64_ordinals() {
    // Wine 12 dlls/msi/msi.spec. The former two-slot shift could call
    // MsiQueryProductStateA instead of the two-argument MsiRecordDataSize.
    for (ordinal, symbol) in [
        (110, "MsiQueryFeatureStateA"),
        (111, "MsiQueryFeatureStateW"),
        (112, "MsiQueryProductStateA"),
        (113, "MsiQueryProductStateW"),
        (114, "MsiRecordDataSize"),
        (115, "MsiRecordGetFieldCount"),
        (116, "MsiRecordGetInteger"),
        (117, "MsiRecordGetStringA"),
        (118, "MsiRecordGetStringW"),
        (119, "MsiRecordIsNull"),
        (120, "MsiRecordReadStream"),
        (121, "MsiRecordSetInteger"),
        (122, "MsiRecordSetStreamA"),
        (123, "MsiRecordSetStreamW"),
        (124, "MsiRecordSetStringA"),
        (125, "MsiRecordSetStringW"),
    ] {
        let named = lookup("msi.dll", symbol).expect(symbol);
        assert_eq!(lookup_ordinal("msi.dll", ordinal), Some(named), "{symbol}");
        assert_ne!(lookup_ordinal("msi.dll", ordinal + 2), Some(named));
    }
}

#[test]
fn desktop_ordinals_match_named_exports_and_stay_in_their_own_dll() {
    for (dll, ordinal, symbol) in [
        ("user32.dll", 2521, "GetProcessUIContextInformation"),
        ("uxtheme.dll", 61, "OpenThemeDataEx"),
    ] {
        let named = lookup(dll, symbol).expect(symbol);
        assert_eq!(lookup_ordinal(dll, ordinal), Some(named), "{dll}!#{ordinal}");
        assert_ne!(lookup_ordinal(dll, ordinal - 1), Some(named));
        assert_ne!(lookup_ordinal(dll, ordinal + 1), Some(named));
    }
    // The old blanket COMCTL32 alias left common-control ordinals in UXTHEME.
    for slot in [17, 345, 410, 411, 412, 413] {
        let control = lookup_ordinal("comctl32.dll", slot).expect("common control");
        assert_ne!(lookup_ordinal("uxtheme.dll", slot), Some(control));
    }
    assert!(lookup_ordinal("user32.dll", 61).is_none());
    assert!(lookup_ordinal("uxtheme.dll", 2521).is_none());
    let thread_pointer = lookup("win32u.dll", "NtUserEnableMouseInPointerForThread").unwrap();
    assert_eq!(lookup_ordinal("user32.dll", 2561), Some(thread_pointer));
    for name in ["#2561", "EnableMouseInPointerForThread", "NtUserEnableMouseInPointerForThread"] {
        assert!(lookup("user32.dll", name).is_none());
    }
    let dispatch = lookup("win32u.dll", "NtUserScheduleDispatchNotification").unwrap();
    assert_eq!(lookup_ordinal("user32.dll", 2582), Some(dispatch));
    for name in ["#2582", "ScheduleDispatchNotification", "NtUserScheduleDispatchNotification"] {
        assert!(lookup("user32.dll", name).is_none());
    }
}

#[test]
fn wine_forwarders_reuse_the_provider_entry_points() {
    // Guest DLLs can have distinct PE thunks for a shared host provider.
    // Check address equality here, and name/ordinal identity in each guest.
    for (source, provider, names) in [
        ("mscorwks.dll", "mscoree.dll", &[
            "StrongNameKeyGen", "StrongNameKeyGenEx", "StrongNameKeyInstall",
            "StrongNameKeyDelete", "StrongNameGetPublicKey",
            "StrongNameSignatureGeneration", "StrongNameSignatureGenerationEx",
        ][..]),
        ("mscorwks.dll", "fusion.dll", &[
            "InitializeFusion", "ClearDownloadCache", "NukeDownloadedCache",
        ][..]),
        ("mapistub.dll", "mapi32.dll", &[
            "BuildDisplayTable@40", "HrSzFromEntryID@12", "HrEntryIDFromSz@12",
            "HrDecomposeEID@28", "HrComposeMsgID@24", "HrDecomposeMsgID@24",
            "HrValidateIPMSubtree@20",
        ][..]),
    ] {
        for &name in names {
            let ptr = lookup(provider, name).expect(name);
            assert!(!win32_rt::is_wine_stub(ptr), "{provider}!{name}");
            assert_eq!(lookup(source, name), Some(ptr), "{source}!{name}");
        }
    }
    for (source, name, provider, target) in [
        ("advapi32", "EventWrite", "ntdll", "EtwEventWrite"),
        ("advapi32", "RegisterTraceGuidsW", "ntdll", "EtwRegisterTraceGuidsW"),
        ("advapi32", "UnregisterTraceGuids", "ntdll", "EtwUnregisterTraceGuids"),
        ("advapi32", "SystemFunction003", "cryptbase", "SystemFunction003"),
        ("advapi32", "SystemFunction006", "cryptsp", "SystemFunction006"),
        ("advapi32", "SystemFunction007", "cryptsp", "SystemFunction007"),
        ("advapi32", "SystemFunction008", "cryptsp", "SystemFunction008"),
        ("advapi32", "SystemFunction009", "cryptsp", "SystemFunction009"),
        ("ole32", "CoGetApartmentType", "combase", "CoGetApartmentType"),
        ("ole32", "RoGetAgileReference", "combase", "RoGetAgileReference"),
    ] {
        let ptr = lookup(&format!("{provider}.dll"), target).expect(target);
        assert_eq!(lookup(&format!("{source}.dll"), name), Some(ptr), "{source}!{name}");
    }
}

#[test]
fn api_set_contracts_follow_the_shared_namespace_and_selected_providers() {
    for (contract, provider, symbol) in [
        (
            "ext-ms-win-gaming-xinput-l1-1-0",
            "xinputuap",
            "XInputGetState",
        ),
        ("ext-ms-win-gdi-gdiplus-l1-1-0", "gdiplus", "GdipSetPenUnit"),
        (
            "ext-ms-win-shell-comctl32-da-l1-1-0",
            "comctl32",
            "DPA_Create",
        ),
        ("api-ms-win-mm-joystick-l1-1-0", "winmm", "joyGetNumDevs"),
        (
            "api-ms-win-shcore-registry-l1-1-1",
            "shcore",
            "SHRegGetValueW",
        ),
        (
            "api-ms-win-shcore-comhelpers-l1-1-0",
            "shcore",
            "IUnknown_Set",
        ),
    ] {
        let canonical = win32_rt::canonical_dll(provider);
        assert_eq!(win32_rt::canonical_dll(contract), canonical, "{contract}");
        let expected = lookup(provider, symbol).expect(symbol);
        assert_eq!(lookup(contract, symbol), Some(expected), "{contract}");
    }
    assert!(lookup(
        "ext-ms-win-dx-d3dkmt-dxcore-l1-1-0",
        "DXCoreCreateAdapterFactory"
    )
    .is_none());
    assert!(lookup("api-ms-win-deprecated-apis-advapi-l1-1-0", "RegOpenKeyExW").is_none());
}
