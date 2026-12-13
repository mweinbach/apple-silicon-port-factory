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
    let mut errors = BTreeSet::new();
    let mut catalog_ordinals = BTreeSet::new();
    let mut runtime_ordinals = BTreeSet::new();
    for row in catalog.lines().skip(1) {
        let mut columns = row.split('\t');
        let dll = columns.next().unwrap();
        let name = columns.next().unwrap();
        let ordinal = columns.next().unwrap();
        names.insert((dll, name));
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
            if !runtime_ordinals.insert((dll.name, ordinal, name)) {
                errors.insert(format!("duplicate ordinal {}!{name} #{ordinal}", dll.name));
            }
        }
        for export in dll.exports {
            if !runtime_names.insert((dll.name, export.name)) {
                errors.insert(format!("duplicate entry {}!{}", dll.name, export.name));
            }
            if lookup(dll.name, export.name) != Some(export.ptr.0) || export.ptr.0.is_null() {
                errors.insert(format!("unreachable {}!{}", dll.name, export.name));
            }
        }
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
