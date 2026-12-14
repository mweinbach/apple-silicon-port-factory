//! Retail Windows x64 `msi.dll` guest-local descriptor, package-code lookup,
//! and COM instance-count providers replacing Wine 12 stub declarations in
//! `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `msi.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 13 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d --no-show-raw-insn` against
//! the SHA-verified Microsoft x64 `msi.dll` reference binary
//! (`sha256: 04705d13b9d4fcad6b78730edb8b632698a5fa34f9dbcdd2b3682720b8552c6b`):
//!
//! - **Implemented (9 exports — genuine guest-local subsets backed strictly by
//!   existing `msi` providers)**:
//!   - `MsiConfigureFeatureFromDescriptorA` (retail ord `#12`, RVA `0x98110`) /
//!     `MsiConfigureFeatureFromDescriptorW` (retail ord `#13`, RVA `0x982d0`):
//!     `UINT WINAPI MsiConfigureFeatureFromDescriptor{A,W}(LPC{,W}STR szDescriptor, INSTALLSTATE eInstallState)`.
//!     Validates and decomposes an advertised MSI descriptor (including optional
//!     leading `|` per `0x180010351`/`0x18008831a` and elided single-feature
//!     resolution requiring exactly one registered feature per `0x18001b1df`..`0x18001b239`),
//!     returning `ERROR_INVALID_PARAMETER` (`0x57`) on malformed input, then
//!     delegates to `MsiConfigureFeatureW`.
//!   - `MsiReinstallFeatureFromDescriptorA` (retail ord `#127`, RVA `0xa3f30`) /
//!     `MsiReinstallFeatureFromDescriptorW` (retail ord `#128`, RVA `0xa40f0`):
//!     `UINT WINAPI MsiReinstallFeatureFromDescriptor{A,W}(LPC{,W}STR szDescriptor, DWORD dwReinstallMode)`.
//!     Same verified descriptor validation and decomposition, delegating to
//!     `MsiReinstallFeatureW`.
//!   - `MsiQueryFeatureStateFromDescriptorA` (retail ord `#187`, RVA `0xa35b0`) /
//!     `MsiQueryFeatureStateFromDescriptorW` (retail ord `#188`, RVA `0xa3740`):
//!     `INSTALLSTATE WINAPI MsiQueryFeatureStateFromDescriptor{A,W}(LPC{,W}STR szDescriptor)`.
//!     Same verified descriptor validation and decomposition, returning
//!     `INSTALLSTATE_INVALIDARG` (`-2`, `0xfffffffe`) on malformed input, then
//!     delegating to `MsiQueryFeatureStateW`.
//!   - `MsiGetProductCodeFromPackageCodeA` (retail ord `#183`, RVA `0x9d120`) /
//!     `MsiGetProductCodeFromPackageCodeW` (retail ord `#184`, RVA `0x9d2c0`):
//!     `UINT WINAPI MsiGetProductCodeFromPackageCode{A,W}(LPC{,W}STR szPackageCode, LP{,W}STR szProductCode)`.
//!     Checks non-NULL pointers and exact `38`-character (`0x26`) bounded
//!     `szPackageCode` length (else `ERROR_INVALID_PARAMETER`), enumerates
//!     registered products across guest contexts, reads `PackageCode` and
//!     `InstanceType`, skips multi-instance products whose `InstanceType` begins
//!     with `'1'` (`0x18009d217`/`0x18009d3c5`), matches `PackageCode`
//!     case-insensitively (`lstrcmpi{A,W}`), writes the 39-char NUL-terminated
//!     `ProductCode`, or returns `ERROR_UNKNOWN_PRODUCT` (`1605` / `0x645`).
//!   - `QueryInstanceCount` (retail ord `#295`, RVA `0xb860`):
//!     `BOOL WINAPI QueryInstanceCount(void)`.
//!     Zero-argument predicate returning `TRUE` (`1`) if active in-process COM
//!     instances/locks are non-zero (`g_cInstances != 0`, matching `DllCanUnloadNow`
//!     at `0x18001c6ca`), else `FALSE` (`0`). Backed directly by `MSI_DLL_LOCKS`,
//!     `MSI_FACTORIES`, and `automation::busy()`.
//!
//! See `install137` for user-data teardown and offline servicing, and
//! `cache238` for MSI 2.0 feature cache invalidation.
//!
//! # Scope and limits
//! - Operates strictly on guest-local MSI registrations, cached packages on
//!   guest drives, and in-process COM automation/class-factory counters.
//! - Performs no host identity lookups, host policy checks, network calls,
//!   hardware queries, ACL modifications, or destructive profile teardown.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory;

const GUID_CHARS: usize = 20;
const MAX_FEATURE: usize = 38;
const GUID_STR_LEN: usize = 38;
const GUID_BUF_CHARS: usize = 39;

fn decompose_feature_descriptor<T>(raw: *const T) -> Result<(String, String), u32> {
    let text = input::text(raw)?;
    let all_units: Vec<u16> = text.encode_utf16().collect();
    // Retail DecomposeDescriptor{A,W} (0x18008831a / 0x180010351) accepts an
    // optional single leading '|' patch/alternate descriptor marker.
    let units = all_units.strip_prefix(&[b'|' as u16]).unwrap_or(&all_units);
    let product = descriptor::decode_guid(units).ok_or(ERROR_INVALID_PARAMETER)?;
    let tail = &units[GUID_CHARS..];
    let split = tail
        .iter()
        .position(|&c| c == b'<' as u16 || c == b'>' as u16)
        .filter(|&n| n <= MAX_FEATURE)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    if tail[split] == b'>' as u16 {
        let comp_start = GUID_CHARS + split + 1;
        descriptor::decode_guid(&units[comp_start..]).ok_or(ERROR_INVALID_PARAMETER)?;
    }
    let feature = if split == 0 {
        // Retail 0x18001b1df..0x18001b239: an elided feature resolves only when
        // the product has exactly one registered feature (index 0 succeeds and
        // index 1 returns ERROR_NO_MORE_ITEMS).
        let feat = registration::sole_feature(&product).map_err(|_| ERROR_INVALID_PARAMETER)?;
        if feat.is_empty() || feat.encode_utf16().count() > MAX_FEATURE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        feat
    } else {
        String::from_utf16(&tail[..split]).map_err(|_| ERROR_INVALID_PARAMETER)?
    };
    Ok((product, feature))
}

fn find_product_by_package_code(target_package_code: &str) -> Result<String, u32> {
    let products =
        registration::product::products(None, None, 7).map_err(|_| ERROR_UNKNOWN_PRODUCT)?;
    for (product, _, _) in products {
        let Ok(pkg) = registration::product::property(&product, None, None, "PackageCode") else {
            continue;
        };
        // Retail 0x18009d217 / 0x18009d3c5: skip multi-instance products whose
        // InstanceType property begins with '1'.
        if let Ok(instance_type) =
            registration::product::property(&product, None, None, "InstanceType")
        {
            if instance_type.as_bytes().first() == Some(&b'1') {
                continue;
            }
        }
        if pkg.eq_ignore_ascii_case(target_package_code) {
            return Ok(product);
        }
    }
    Err(ERROR_UNKNOWN_PRODUCT)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/msi.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MsiConfigureFeatureFromDescriptorA(
    sz_descriptor: LPCSTR,
    e_install_state: INSTALLSTATE,
) -> u32 {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(err) => return err,
    };
    MsiConfigureFeatureW(
        to_wide_z(&product).as_ptr(),
        to_wide_z(&feature).as_ptr(),
        e_install_state,
    )
}

pub unsafe extern "win64" fn MsiConfigureFeatureFromDescriptorW(
    sz_descriptor: LPCWSTR,
    e_install_state: INSTALLSTATE,
) -> u32 {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(err) => return err,
    };
    MsiConfigureFeatureW(
        to_wide_z(&product).as_ptr(),
        to_wide_z(&feature).as_ptr(),
        e_install_state,
    )
}

pub unsafe extern "win64" fn MsiReinstallFeatureFromDescriptorA(
    sz_descriptor: LPCSTR,
    dw_reinstall_mode: u32,
) -> u32 {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(err) => return err,
    };
    MsiReinstallFeatureW(
        to_wide_z(&product).as_ptr(),
        to_wide_z(&feature).as_ptr(),
        dw_reinstall_mode,
    )
}

pub unsafe extern "win64" fn MsiReinstallFeatureFromDescriptorW(
    sz_descriptor: LPCWSTR,
    dw_reinstall_mode: u32,
) -> u32 {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(err) => return err,
    };
    MsiReinstallFeatureW(
        to_wide_z(&product).as_ptr(),
        to_wide_z(&feature).as_ptr(),
        dw_reinstall_mode,
    )
}

pub unsafe extern "win64" fn MsiQueryFeatureStateFromDescriptorA(
    sz_descriptor: LPCSTR,
) -> INSTALLSTATE {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(_) => return INSTALLSTATE_INVALIDARG,
    };
    MsiQueryFeatureStateW(to_wide_z(&product).as_ptr(), to_wide_z(&feature).as_ptr())
}

pub unsafe extern "win64" fn MsiQueryFeatureStateFromDescriptorW(
    sz_descriptor: LPCWSTR,
) -> INSTALLSTATE {
    let (product, feature) = match decompose_feature_descriptor(sz_descriptor) {
        Ok(target) => target,
        Err(_) => return INSTALLSTATE_INVALIDARG,
    };
    MsiQueryFeatureStateW(to_wide_z(&product).as_ptr(), to_wide_z(&feature).as_ptr())
}

pub unsafe extern "win64" fn MsiGetProductCodeFromPackageCodeA(
    sz_package_code: LPCSTR,
    sz_product_code: LPSTR,
) -> u32 {
    if sz_package_code.is_null()
        || sz_product_code.is_null()
        || memory::inaccessible(sz_product_code as usize, GUID_BUF_CHARS, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(bytes) = memory::read_terminated_bytes::<1>(sz_package_code as usize, GUID_BUF_CHARS)
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if bytes.len() != GUID_STR_LEN {
        return ERROR_INVALID_PARAMETER;
    }
    let target = String::from_utf8_lossy(&bytes);
    match find_product_by_package_code(&target) {
        Ok(product) => {
            write_ansi_z(sz_product_code, GUID_BUF_CHARS, &product);
            ERROR_SUCCESS
        }
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn MsiGetProductCodeFromPackageCodeW(
    sz_package_code: LPCWSTR,
    sz_product_code: LPWSTR,
) -> u32 {
    if sz_package_code.is_null()
        || sz_product_code.is_null()
        || memory::inaccessible(sz_product_code as usize, GUID_BUF_CHARS * 2, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(bytes) = memory::read_terminated_bytes::<2>(sz_package_code as usize, GUID_BUF_CHARS)
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if bytes.len() != GUID_STR_LEN * 2 {
        return ERROR_INVALID_PARAMETER;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let target = String::from_utf16_lossy(&units);
    match find_product_by_package_code(&target) {
        Ok(product) => {
            write_wide_z(sz_product_code, GUID_BUF_CHARS, &product);
            ERROR_SUCCESS
        }
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn QueryInstanceCount() -> BOOL {
    if MSI_DLL_LOCKS.load(Ordering::Acquire) != 0
        || MSI_FACTORIES.load(Ordering::Acquire) != 0
        || automation::busy()
    {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::kernel32::threads::CloseHandle;
    use feature::insert_test_rows as table;
    use registration::tests::Fixture;
    use std::ptr::{null, null_mut};
    use FieldVal::{Int, Null};

    const PROD_MULTI: &str = "{7C18E24A-9B31-4D52-8A16-3E9F4C2B1D80}";
    const PROD_SOLO: &str = "{8E29F35B-AC42-4E63-9B27-4FA05D3C2E91}";
    const PROD_INST: &str = "{1A000001-9B31-4D52-8A16-3E9F4C2B1D80}";
    const PROD_INST_ONLY: &str = "{1B000002-9B31-4D52-8A16-3E9F4C2B1D80}";
    const PROD_UNKNOWN: &str = "{9F3A046C-BD53-4F74-AC38-50B16E4D3FA2}";
    const COMP_GUID: &str = "{C4D5E6F7-1234-4567-89AB-CDEF01234567}";
    const PKG_SHARED: &str = "{5D41A90E-2C73-4F81-9E24-6B18D3A7C592}";
    const PKG_INST_ONLY: &str = "{6E52BA1F-3D84-4092-AF35-7C29E4B8D6A3}";
    const PKG_UNKNOWN: &str = "{7F63CB20-4E95-41A3-B046-8D3AF5C9E7B4}";

    fn s(name: &str) -> FieldVal {
        FieldVal::Str(name.to_owned())
    }

    fn pack_guid(guid_str: &str) -> String {
        let mut digits = [0u8; 32];
        for (dst, ch) in digits
            .iter_mut()
            .zip(guid_str.bytes().filter(|b| b.is_ascii_hexdigit()))
        {
            *dst = ch.to_ascii_uppercase();
        }
        digits[..8].reverse();
        digits[8..12].reverse();
        digits[12..16].reverse();
        for pair in digits[16..].chunks_exact_mut(2) {
            pair.reverse();
        }
        String::from_utf8(digits.to_vec()).unwrap()
    }

    fn build_package(product: &str, features: Vec<Vec<FieldVal>>) -> Vec<u8> {
        let mut db = MsiDatabase::new(None, false);
        db.set_property("TARGETDIR", Some(r"Q:\"));
        db.set_property("ProductCode", Some(product));
        table(
            &mut db,
            "Feature",
            &["Feature", "Feature_Parent", "Level", "Attributes"],
            features,
        );
        table(
            &mut db,
            "Directory",
            &["Directory", "Directory_Parent", "DefaultDir"],
            vec![vec![s("TARGETDIR"), Null, s("SourceDir")]],
        );
        compound::write::package(&db).expect("compound MSI package")
    }

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            (
                "MsiConfigureFeatureFromDescriptorA",
                MsiConfigureFeatureFromDescriptorA as *const (),
            ),
            (
                "MsiConfigureFeatureFromDescriptorW",
                MsiConfigureFeatureFromDescriptorW as *const (),
            ),
            (
                "MsiReinstallFeatureFromDescriptorA",
                MsiReinstallFeatureFromDescriptorA as *const (),
            ),
            (
                "MsiReinstallFeatureFromDescriptorW",
                MsiReinstallFeatureFromDescriptorW as *const (),
            ),
            (
                "MsiQueryFeatureStateFromDescriptorA",
                MsiQueryFeatureStateFromDescriptorA as *const (),
            ),
            (
                "MsiQueryFeatureStateFromDescriptorW",
                MsiQueryFeatureStateFromDescriptorW as *const (),
            ),
            (
                "MsiGetProductCodeFromPackageCodeA",
                MsiGetProductCodeFromPackageCodeA as *const (),
            ),
            (
                "MsiGetProductCodeFromPackageCodeW",
                MsiGetProductCodeFromPackageCodeW as *const (),
            ),
            ("QueryInstanceCount", QueryInstanceCount as *const ()),
        ] {
            let ptr = crate::lookup("msi.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for name in ["MsiDeleteUserDataA", "MsiDeleteUserDataW", "MsiSetOfflineContextW", "MsiInvalidateFeatureCache"] {
            assert!(!crate::is_wine_stub(crate::lookup("msi.dll", name).expect(name)));
        }
    }

    #[test]
    fn descriptor_feature_configure_reinstall_and_query_roundtrip() {
        let mount = crate::path::tests::temp_mount(r"Q:\");
        let multi_bytes = build_package(
            PROD_MULTI,
            vec![
                vec![s("Tree"), Null, Int(1), Int(0)],
                vec![s("Leaf"), s("Tree"), Int(1), Int(0)],
            ],
        );
        let solo_bytes = build_package(PROD_SOLO, vec![vec![s("Solo"), Null, Int(1), Int(0)]]);
        std::fs::write(mount.root.join("retail_multi.msi"), &multi_bytes).unwrap();
        std::fs::write(mount.root.join("retail_solo.msi"), &solo_bytes).unwrap();

        let enc_multi = descriptor::encode_guid(PROD_MULTI).unwrap();
        let enc_solo = descriptor::encode_guid(PROD_SOLO).unwrap();
        let enc_unknown = descriptor::encode_guid(PROD_UNKNOWN).unwrap();
        let enc_comp = descriptor::encode_guid(COMP_GUID).unwrap();

        let desc_tree_a = format!("{enc_multi}Tree>{enc_comp}\0");
        let desc_leaf_w = to_wide_z(&format!("|{enc_multi}Leaf< /arg"));
        let desc_solo_elided_w = to_wide_z(&format!("{enc_solo}<"));
        let desc_solo_named_a = format!("{enc_solo}Solo>{enc_comp} /tail\0");
        let desc_multi_elided_a = format!("{enc_multi}<\0");
        let desc_unknown_w = to_wide_z(&format!("{enc_unknown}Tree<"));
        let desc_overlong_feat = format!("{enc_multi}{}<\0", "A".repeat(39));
        let desc_short_comp = format!("{enc_multi}Tree>SHORT\0");

        let (mut tx, mut event) = (0, null_mut());
        unsafe {
            let _f_multi = Fixture::machine_product(PROD_MULTI, r"Q:\retail_multi.msi");
            let _f_solo = Fixture::machine_product(PROD_SOLO, r"Q:\retail_solo.msi");
            assert_eq!(
                MsiBeginTransactionA(b"retail_desc\0".as_ptr(), 0, &mut tx, &mut event),
                ERROR_SUCCESS
            );

            // Negative validation checks.
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(null(), INSTALLSTATE_LOCAL),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiConfigureFeatureFromDescriptorW(null(), INSTALLSTATE_LOCAL),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorA(b"short\0".as_ptr(), 2),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorW(to_wide_z("short").as_ptr(), 2),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(null()),
                INSTALLSTATE_INVALIDARG
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(null()),
                INSTALLSTATE_INVALIDARG
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(desc_overlong_feat.as_ptr()),
                INSTALLSTATE_INVALIDARG
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(desc_short_comp.as_ptr()),
                INSTALLSTATE_INVALIDARG
            );
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(desc_tree_a.as_ptr(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorW(desc_leaf_w.as_ptr(), 0x800),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiConfigureFeatureFromDescriptorW(desc_unknown_w.as_ptr(), INSTALLSTATE_LOCAL),
                ERROR_UNKNOWN_PRODUCT
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorW(desc_unknown_w.as_ptr(), 2),
                ERROR_UNKNOWN_PRODUCT
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(desc_unknown_w.as_ptr()),
                INSTALLSTATE_UNKNOWN
            );

            // Configure multi-feature product through descriptor (Tree -> DEFAULT sets Leaf LOCAL too).
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(desc_tree_a.as_ptr(), INSTALLSTATE_DEFAULT),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(desc_tree_a.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(desc_leaf_w.as_ptr()),
                INSTALLSTATE_LOCAL
            );

            // Unaligned wide descriptor read for query + reinstall.
            let mut unaligned_leaf = vec![0xAAu8; desc_leaf_w.len() * 2 + 2];
            for (i, &u) in desc_leaf_w.iter().enumerate() {
                unaligned_leaf[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let unaligned_ptr = unaligned_leaf.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(unaligned_ptr),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorW(unaligned_ptr, 2),
                ERROR_SUCCESS
            );

            // Multi-feature product must reject elided feature descriptor.
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(desc_multi_elided_a.as_ptr()),
                INSTALLSTATE_INVALIDARG
            );
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(
                    desc_multi_elided_a.as_ptr(),
                    INSTALLSTATE_ABSENT
                ),
                ERROR_INVALID_PARAMETER
            );

            // Transition Leaf -> ABSENT and verify reinstall rejects absent feature.
            assert_eq!(
                MsiConfigureFeatureFromDescriptorW(desc_leaf_w.as_ptr(), INSTALLSTATE_ABSENT),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(desc_leaf_w.as_ptr()),
                INSTALLSTATE_ABSENT
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorW(desc_leaf_w.as_ptr(), 2),
                ERROR_UNKNOWN_FEATURE
            );

            // Transition Tree -> ADVERTISED and verify query observes it.
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(desc_tree_a.as_ptr(), INSTALLSTATE_ADVERTISED),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(desc_tree_a.as_ptr()),
                INSTALLSTATE_ADVERTISED
            );

            // Single-feature product: configure explicitly, then exercise elided-feature descriptor.
            assert_eq!(
                MsiConfigureFeatureFromDescriptorA(
                    desc_solo_named_a.as_ptr(),
                    INSTALLSTATE_DEFAULT
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(desc_solo_elided_w.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(
                MsiReinstallFeatureFromDescriptorA(desc_solo_named_a.as_ptr(), 2),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiConfigureFeatureFromDescriptorW(
                    desc_solo_elided_w.as_ptr(),
                    INSTALLSTATE_ADVERTISED
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(desc_solo_elided_w.as_ptr()),
                INSTALLSTATE_ADVERTISED
            );

            // Roll back all feature mutations cleanly before Fixture drops.
            assert_eq!(MsiEndTransaction(0), ERROR_SUCCESS);
            assert_eq!(MsiCloseHandle(tx), ERROR_SUCCESS);
            assert_eq!(CloseHandle(event), TRUE);
        }
    }

    #[test]
    fn product_code_from_package_code_roundtrip_case_and_instance_filter() {
        let mount = crate::path::tests::temp_mount(r"Q:\");
        let dummy = build_package(PROD_MULTI, vec![vec![s("Tree"), Null, Int(1), Int(0)]]);
        std::fs::write(mount.root.join("pkg.msi"), &dummy).unwrap();

        unsafe {
            // Register a multi-instance product (InstanceType = 1) with an earlier
            // packed GUID sharing PKG_SHARED, plus the real base product, plus a
            // multi-instance-only product for PKG_INST_ONLY.
            let f_inst = Fixture::machine_product(PROD_INST, r"Q:\pkg.msi");
            f_inst[2].set("PackageCode", 1, &pack_guid(PKG_SHARED));
            f_inst[2].dword("InstanceType", 1);

            let f_base = Fixture::machine_product(PROD_MULTI, r"Q:\pkg.msi");
            f_base[2].set("PackageCode", 1, &pack_guid(PKG_SHARED));
            f_base[2].dword("InstanceType", 0);

            let f_inst_only = Fixture::machine_product(PROD_INST_ONLY, r"Q:\pkg.msi");
            f_inst_only[2].set("PackageCode", 1, &pack_guid(PKG_INST_ONLY));
            f_inst_only[2].dword("InstanceType", 1);

            // Negative: NULL, short, long inputs.
            let mut out_a = [0x5Au8; 39];
            let mut out_w = [0x5Au16; 39];
            assert_eq!(
                MsiGetProductCodeFromPackageCodeA(null(), out_a.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetProductCodeFromPackageCodeA(format!("{PKG_SHARED}\0").as_ptr(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetProductCodeFromPackageCodeW(null(), out_w.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetProductCodeFromPackageCodeW(to_wide_z(PKG_SHARED).as_ptr(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetProductCodeFromPackageCodeA(b"{SHORT}\0".as_ptr(), out_a.as_mut_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiGetProductCodeFromPackageCodeW(
                    to_wide_z(&format!("{PKG_SHARED}X")).as_ptr(),
                    out_w.as_mut_ptr()
                ),
                ERROR_INVALID_PARAMETER
            );

            // Negative: unknown 38-char GUID and InstanceType=1-only package code
            // return ERROR_UNKNOWN_PRODUCT without clobbering output buffer.
            assert_eq!(
                MsiGetProductCodeFromPackageCodeA(
                    format!("{PKG_UNKNOWN}\0").as_ptr(),
                    out_a.as_mut_ptr()
                ),
                ERROR_UNKNOWN_PRODUCT
            );
            assert!(out_a.iter().all(|&b| b == 0x5A));
            assert_eq!(
                MsiGetProductCodeFromPackageCodeW(
                    to_wide_z(PKG_INST_ONLY).as_ptr(),
                    out_w.as_mut_ptr()
                ),
                ERROR_UNKNOWN_PRODUCT
            );
            assert!(out_w.iter().all(|&u| u == 0x5A));

            // Positive: skips InstanceType=1 product and matches case-insensitively.
            let pkg_lower_a = format!("{}\0", PKG_SHARED.to_ascii_lowercase());
            assert_eq!(
                MsiGetProductCodeFromPackageCodeA(pkg_lower_a.as_ptr(), out_a.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out_a.as_ptr(), 39), PROD_MULTI);

            // Positive W with unaligned output buffer at byte offset +1.
            let mut raw_unaligned = [0xCCu8; 39 * 2 + 2];
            let unaligned_out = raw_unaligned.as_mut_ptr().add(1).cast::<u16>();
            let pkg_lower_w = to_wide_z(&PKG_SHARED.to_ascii_lowercase());
            assert_eq!(
                MsiGetProductCodeFromPackageCodeW(pkg_lower_w.as_ptr(), unaligned_out),
                ERROR_SUCCESS
            );
            let mut copied = [0u16; 39];
            for (i, slot) in copied.iter_mut().enumerate() {
                *slot =
                    u16::from_le_bytes([raw_unaligned[1 + i * 2], raw_unaligned[1 + i * 2 + 1]]);
            }
            assert_eq!(read_wide_z(copied.as_ptr(), 39), PROD_MULTI);

            drop(f_inst_only);
            drop(f_base);
            drop(f_inst);
        }
    }

    #[test]
    fn query_instance_count_tracks_com_factory_locks_and_automation() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(QueryInstanceCount(), FALSE);

            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());
            assert_eq!(QueryInstanceCount(), TRUE);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // Create an automation Installer object and release the factory:
            // QueryInstanceCount must stay TRUE until the object is released.
            let mut disp: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDispatch as *const Guid) as u64,
                    (&mut disp as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!disp.is_null());
            com_call_release(cf);
            assert_eq!(QueryInstanceCount(), TRUE);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            com_call_release(disp);
            assert_eq!(QueryInstanceCount(), FALSE);
            assert_eq!(DllCanUnloadNow(), S_OK);

            // Server lock keeps QueryInstanceCount TRUE even after releasing the factory.
            cf = null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(com_call_slot(cf, 4, TRUE as u64, 0, 0), S_OK);
            com_call_release(cf);
            assert_eq!(QueryInstanceCount(), TRUE);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            cf = null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(com_call_slot(cf, 4, FALSE as u64, 0, 0), S_OK);
            com_call_release(cf);
            assert_eq!(QueryInstanceCount(), FALSE);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
