//! Retail-verified guest-local `setupapi.dll` device-exclusion export
//! replacing its Wine 12 `db/wine12_exports.tsv` stub row:
//! - `ShouldDeviceBeExcluded` (canonical Wine/legacy alias for retail
//!   `pSetupShouldDeviceBeExcluded`)
//!
//! # Static retail ABI evidence
//! Verified via read-only PE/CodeView header parsing, PDB `S_PUB32` +
//! `OMAP_FROM_SRC` symbol resolution, and `llvm-objdump -d --no-show-raw-insn`
//! against Microsoft retail binaries and PDBs (never executed):
//! - **Windows 11 x64 `setupapi.dll`** (MSDL `FE97FF8D47c000`, ImageBase
//!   `0x180000000`, SHA-256
//!   `388c52e742cab788258e7d388688b04a9ecea2436309b91842f98d2292d8991a`,
//!   matching `setupapi.pdb` key `878AB9B7E0A11794767C2D57630149541`):
//!   - `pSetupShouldDeviceBeExcluded` (ord `#661`, RVA `0x57cf0`, VA
//!     `0x180057cf0..0x180057e2f`): locks `InfHandle` via `SpInfLockInf`
//!     (returning `FALSE` on invalid handle), locates section `pszControlFlags`
//!     (`0x1800ea1f8` = `L"ControlFlags"`) via `SpInfLocateSection` (unlocking
//!     and returning `FALSE` if absent), invokes `pSetupShouldDevBeExcluded`
//!     (RVA `0x467f0`, VA `0x1800467f0..0x1800468c9`) first with
//!     `AlwaysExclude = 0` (`pszExcludeFromSelectList` at `0x1800e4208`:
//!     `[L"ExcludeFromSelect", L"ExcludeFromSelect.NT", L"ExcludeFromSelect.NTamd64"]`)
//!     and, if `FALSE`, with `AlwaysExclude = 1`
//!     (`pszAlwaysExcludeFromSelectList` at `0x1800e41f0`:
//!     `[L"AlwaysExcludeFromSelect", L"AlwaysExcludeFromSelect.NT", L"AlwaysExcludeFromSelect.NTamd64"]`),
//!     then unlocks `InfHandle` and returns `BOOL`.
//! - **Windows 10 19041 x64 `spinf.dll`** (MSDL `53514C771b000`, ImageBase
//!   `0x161000000`, SHA-256
//!   `899e7b8c9b976b0da029f1708e981eb49d739f53d5cebc7fab8f9aaf5afe1f03`,
//!   matching `spinf.pdb` key `3D8E62E0A6964053B12F170B519774A41`, SHA-256
//!   `88020afee9e42e4b11fd39421f569e26de4ad017e1cac49b1959624a50e85bf0`):
//!   - `SpInfFindValueInSectionList` (ord `#7`, RVA `0x73d0`, VA
//!     `0x1610073d0..0x1610075ba`): walks keyed lines (`flags & 2`) in the
//!     located section, matches keys against `KeyList[0..3]`, scans 1-based
//!     fields via `SpInfGetField`, matches literal `L"*"` before touching
//!     `DeviceId` (`0x161007527..0x161007531`) or case-insensitively via
//!     `msvcrt!_wcsicmp` (`0x16100753e`), writes `*ArchitectureOnly = (key_idx == 2)`
//!     only on match when non-NULL (`0x161007567..0x161007580`), and leaves
//!     `LastError` untouched.
//! - **Windows 7 SP1 `setupapi.pdb`** x64 (`2cc60eb08d30de7f5f5c2412cdb61aa6e2c15d7dfc4b567e7ff5884185a79bc5`,
//!   `pSetupShouldDeviceBeExcluded` at `sec 1:0xb708`,
//!   `pSetupShouldDevBeExcluded` at `sec 1:0xb834`) and x86
//!   (`c357b0e484dbf670439a1de3da31e747f1005dcd848a90fc8768727b81d2e575`,
//!   `_pSetupShouldDeviceBeExcluded@12` at `sec 1:0x1f862`).
//! - **Windows XP SP3 x86 `setupapi.dll`** (`5.1.2600.5512`, MSDL
//!   `4802A10Bf3000`, SHA-256
//!   `b1c5a16a73250dea900ff6ece71f604e2411b4fdfd497564beb7d867a75640bf`,
//!   matching `setupapi.pdb` key `9D52182415AA4179960B37F4C694F90D2`, SHA-256
//!   `c5c1a2a4fdb349604721959e67d7780fa0a7b8f068a550eaa79f1a37ed8f0576`):
//!   - `_pSetupShouldDeviceBeExcluded@12` (ord `#578`, RVA `0x21636`) and
//!     `_pSetupShouldDevBeExcluded@16` (RVA `0x20ebd`), confirming the same
//!     3-argument `(PCWSTR DeviceId, HINF InfHandle, PBOOL ArchitectureOnly) -> BOOL`
//!     contract across XP, Win7, Win10, and Win11.
//!
//! # Reassessment of remaining target stub rows (withheld — stay Wine 12 exception thunks)
//! - **Retired failure-only / constant no-op exports in retail x64 `cfgmgr32.dll`**
//!   (MSDL `A23A38D959000`, SHA-256
//!   `a8027c8671a07b130d72d145254b3417c8e816f53547b8ecde4f5fc189439bfb`, to
//!   which retail `setupapi.dll` forwards; also asserted as withheld on
//!   `cfgmgr32.dll` by `cfgmgr32::retail`):
//!   - `CM_Run_Detection` (`cfgmgr32` ord `#223`, RVA `0x26f80`; `setupapi` ord `#200`)
//!     and `CM_Run_Detection_Ex` (`cfgmgr32` ord `#224`, RVA `0x26fa0`; `setupapi` ord `#201`):
//!     failure-only stubs returning `CR_CALL_NOT_IMPLEMENTED` (`0x34`) on all valid inputs.
//!   - `CMP_Init_Detection` (`cfgmgr32` ord `#5`, RVA `0x26b90`; `setupapi` ord `#3`):
//!     failure-only stub returning `CR_CALL_NOT_IMPLEMENTED` (`0x34`) for `0x07020420`, else `CR_INVALID_DATA`.
//!   - `CMP_GetBlockedDriverInfo` (`cfgmgr32` ord `#1`, RVA `0x26ae0`; `setupapi` ord `#1`):
//!     failure-only stub returning `CR_CALL_NOT_IMPLEMENTED` (`0x34`) on all valid inputs.
//!   - `CMP_Report_LogOn` (`cfgmgr32` ord `#8`, RVA `0x26bb0`; `setupapi` ord `#4`):
//!     inert constant stub checking `ecx == 0x07020420` (`CR_SUCCESS` vs `CR_INVALID_DATA`) with zero state.
//!   - `CMP_RegisterServiceNotification` (`cfgmgr32` ord `#6`, RVA `0x27160`):
//!     3-byte `xor eax, eax; ret` inert no-op with unverifiable arity.
//! - **Removed private exports with incompatible cross-release ABI**:
//!   - `CMP_RegisterNotification` and `CMP_UnregisterNotification` (`setupapi.dll`):
//!     absent from Win7 SP1 (`setupapi.pdb`), Win10, and Win11 `setupapi.dll`/`cfgmgr32.dll`;
//!     XP SP3 `setupapi.dll` exports 4-arg `_CMP_RegisterNotification@16` (ord `#4`,
//!     RVA `0xec3f`, `retl $0x10`) and 1-arg `_CMP_UnregisterNotification@4` (ord `#6`,
//!     RVA `0xee27`), whereas Windows Vista (`mingw-w64` `lib32/setupapi.def`, matching
//!     576/578 XP exports) incompatibly changed `CMP_RegisterNotification` to 6-arg `@24`.
//!     No single unguessed Win64 export ABI exists; modern Windows uses
//!     `cfgmgr32!CMP_Register_Notification` and `user32!RegisterDeviceNotificationW` ->
//!     `sechost!I_ScRegisterDeviceNotification`.
//! - **Removed pre-XP legacy names with zero retail binary, PDB, or SDK signature**:
//!   - `CM_Reset_Children_Marks`, `CM_Reset_Children_Marks_Ex`,
//!     `CM_Remove_Unmarked_Children`, `CM_Remove_Unmarked_Children_Ex`, and
//!     `CMP_WaitServices` (`setupapi.dll`): absent from XP SP3, Win7 SP1, Win10,
//!     and Win11 `setupapi.dll`/`cfgmgr32.dll`/PDBs, Windows SDK, MinGW-w64, and
//!     ReactOS; no verified signature or marking protocol exists.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::size_of;

use crate::kernel32::memory::read_terminated_bytes;
use crate::strings::to_wide_z;
use crate::types::{BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, TRUE};
use crate::ucrt::string::_wcsicmp;

use super::cfgmgr::accessible;
use super::inf::actions::{self, Row};

const MAX_DEVICE_ID_UNITS: usize = 4096;

const EXCLUDE_FROM_SELECT_KEYS: [&str; 3] = [
    "ExcludeFromSelect",
    "ExcludeFromSelect.NT",
    "ExcludeFromSelect.NTamd64",
];

const ALWAYS_EXCLUDE_FROM_SELECT_KEYS: [&str; 3] = [
    "AlwaysExcludeFromSelect",
    "AlwaysExcludeFromSelect.NT",
    "AlwaysExcludeFromSelect.NTamd64",
];

enum ScanResult {
    Matched { arch_specific: bool },
    NotMatched,
    InvalidDeviceId,
}

fn read_wide_z(ptr: LPCWSTR) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_DEVICE_ID_UNITS).ok()?;
    let mut units = Vec::with_capacity(bytes.len() / 2 + 1);
    for chunk in bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    units.push(0);
    Some(units)
}

fn scan_control_flags(
    rows: &[Row],
    device_id: LPCWSTR,
    cached_id: &mut Option<Option<Vec<u16>>>,
    keys: &[&str; 3],
) -> ScanResult {
    for row in rows {
        if row.key.is_empty() {
            continue;
        }
        let Some(key_idx) = keys.iter().position(|k| row.key.eq_ignore_ascii_case(k)) else {
            continue;
        };
        let arch_specific = key_idx == keys.len() - 1;
        for field in &row.fields {
            // Retail SpInfFindValueInSectionList (0x161007527..0x161007531) checks
            // literal L"*" before touching DeviceId.
            if field == "*" {
                return ScanResult::Matched { arch_specific };
            }
            let dev_w = cached_id.get_or_insert_with(|| read_wide_z(device_id));
            let Some(dev_w) = dev_w.as_deref() else {
                return ScanResult::InvalidDeviceId;
            };
            let field_w = to_wide_z(field);
            if unsafe { _wcsicmp(field_w.as_ptr(), dev_w.as_ptr()) } == 0 {
                return ScanResult::Matched { arch_specific };
            }
        }
    }
    ScanResult::NotMatched
}

/// Evaluate whether `device_id` is excluded by `[ControlFlags]`
/// `ExcludeFromSelect[.{NT,NTamd64}]` or `AlwaysExcludeFromSelect[.{NT,NTamd64}]`
/// directives in an open `HINF` handle.
///
/// When excluded and `architecture_only` is non-NULL, writes `TRUE` if matched
/// via `*.NTamd64` or `FALSE` if matched via an undecorated or `*.NT` key.
/// Preserves `*architecture_only` on non-match and preserves thread `LastError`.
pub unsafe extern "win64" fn ShouldDeviceBeExcluded(
    device_id: LPCWSTR,
    inf_handle: HANDLE,
    architecture_only: *mut BOOL,
) -> BOOL {
    if inf_handle.is_null() || inf_handle == INVALID_HANDLE_VALUE {
        return FALSE;
    }
    let Ok(rows) = actions::rows(inf_handle, "ControlFlags") else {
        return FALSE;
    };
    let mut cached_id: Option<Option<Vec<u16>>> = None;
    let matched = match scan_control_flags(
        &rows,
        device_id,
        &mut cached_id,
        &EXCLUDE_FROM_SELECT_KEYS,
    ) {
        ScanResult::Matched { arch_specific } => Some(arch_specific),
        ScanResult::InvalidDeviceId => return FALSE,
        ScanResult::NotMatched => match scan_control_flags(
            &rows,
            device_id,
            &mut cached_id,
            &ALWAYS_EXCLUDE_FROM_SELECT_KEYS,
        ) {
            ScanResult::Matched { arch_specific } => Some(arch_specific),
            ScanResult::InvalidDeviceId | ScanResult::NotMatched => None,
        },
    };
    let Some(arch_specific) = matched else {
        return FALSE;
    };
    if !architecture_only.is_null() {
        if !accessible(architecture_only as usize, size_of::<BOOL>(), true) {
            return FALSE;
        }
        architecture_only.write_unaligned(if arch_specific { TRUE } else { FALSE });
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::setupapi::cfgmgr::{
        CM_Get_DevNode_Registry_PropertyW, CM_Set_DevNode_Registry_PropertyW,
    };
    use crate::misc::setupapi::devices::{
        SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDestroyDeviceInfoList,
        SetupDiRegisterDeviceInfo, SetupDiRemoveDevice,
    };
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::misc::setupapi::inf::{
        SetupCloseInfFile, SetupOpenAppendInfFileW, SetupOpenInfFileW,
    };
    use crate::misc::setupapi::primary_display_adapter;
    use crate::strings::from_wide;
    use crate::teb::{last_error, set_last_error};

    const INF_STYLE_WIN4: u32 = 2;
    const CR_SUCCESS: u32 = 0;
    const CM_DRP_HARDWAREID: u32 = 2;
    const PAGE_STRIDE: usize = 0x4000;

    fn encode_wide_z_bytes(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in to_wide_z(text) {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn should_device_be_excluded_matches_control_flags_precedence_and_append() {
        let mut mount = TestMount::new();
        let main_inf = mount.write(
            "dev110_main.inf",
            concat!(
                "[Version]\r\n",
                "Signature=\"$Windows NT$\"\r\n",
                "[ControlFlags]\r\n",
                "ExcludeFromSelect\r\n",
                "ExcludeFromSelect = PCI\\VEN_1111&DEV_0001, %StringId%\r\n",
                "ExcludeFromSelect.NT = PCI\\VEN_1111&DEV_0002\r\n",
                "ExcludeFromSelect.NTamd64 = PCI\\VEN_1111&DEV_0003\r\n",
                "ExcludeFromSelect.NTx86 = PCI\\VEN_1111&DEV_0004\r\n",
                "ExcludeFromSelect.NTamd64 = PCI\\ORDER\r\n",
                "ExcludeFromSelect = PCI\\ORDER\r\n",
                "ExcludeFromSelect = PCI\\BOTH\r\n",
                "AlwaysExcludeFromSelect = PCI\\VEN_1111&DEV_0005\r\n",
                "AlwaysExcludeFromSelect.NT = PCI\\VEN_1111&DEV_0006\r\n",
                "AlwaysExcludeFromSelect.NTamd64 = PCI\\VEN_1111&DEV_0007, PCI\\BOTH\r\n",
                "AlwaysExcludeFromSelect.NTx86 = PCI\\VEN_1111&DEV_0008\r\n",
                "[Strings]\r\n",
                "StringId = \"PCI\\VEN_1111&DEV_STR1\"\r\n",
            )
            .as_bytes(),
        );
        let append_inf = mount.write(
            "dev110_append.inf",
            concat!(
                "[Version]\r\n",
                "Signature=\"$Windows NT$\"\r\n",
                "[ControlFlags]\r\n",
                "AlwaysExcludeFromSelect.NTamd64 = PCI\\APPENDED\r\n",
            )
            .as_bytes(),
        );
        let nocf_inf = mount.write(
            "dev110_nocf.inf",
            b"[Version]\r\nSignature=\"$Windows NT$\"\r\n",
        );
        let wild_inf = mount.write(
            "dev110_wild.inf",
            concat!(
                "[Version]\r\n",
                "Signature=\"$Windows NT$\"\r\n",
                "[ControlFlags]\r\n",
                "ExcludeFromSelect = *\r\n",
            )
            .as_bytes(),
        );
        let wild_always_arch = mount.write(
            "dev110_wild_always.inf",
            concat!(
                "[Version]\r\n",
                "Signature=\"$Windows NT$\"\r\n",
                "[ControlFlags]\r\n",
                "AlwaysExcludeFromSelect.NTamd64 = *\r\n",
            )
            .as_bytes(),
        );

        unsafe {
            let hinf = SetupOpenInfFileW(
                to_wide_z(&main_inf).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(hinf, INVALID_HANDLE_VALUE);

            set_last_error(0x1357_2468);

            // Undecorated, .NT, .NTamd64, and %StringId% expansion under ExcludeFromSelect.
            let mut arch: BOOL = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"pci\ven_1111&dev_0001").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);
            assert_eq!(last_error(), 0x1357_2468);

            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_STR1").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0002").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            arch = 0;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"pci\ven_1111&dev_0003").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, TRUE);

            // Optional NULL architecture_only parameter.
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0003").as_ptr(), hinf, null_mut()),
                TRUE
            );

            // Wrong-arch .NTx86 entries do not match on Win64; sentinel untouched.
            arch = 0x5555_5555;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0004").as_ptr(), hinf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x5555_5555);
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0008").as_ptr(), hinf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x5555_5555);

            // AlwaysExcludeFromSelect[.{NT,NTamd64}] second pass.
            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0005").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0006").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            arch = 0;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0007").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, TRUE);

            // Precedence: ExcludeFromSelect (pass 1) beats AlwaysExcludeFromSelect.NTamd64 (pass 2).
            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\BOTH").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            // Section line order within pass 1: earlier .NTamd64 line wins.
            arch = 0;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\ORDER").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, TRUE);

            // Appended INF via SetupOpenAppendInfFileW extends [ControlFlags].
            arch = 0x3333_3333;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\APPENDED").as_ptr(), hinf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x3333_3333);
            assert_eq!(
                SetupOpenAppendInfFileW(to_wide_z(&append_inf).as_ptr(), hinf, null_mut()),
                TRUE
            );
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"pci\appended").as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, TRUE);

            // Keyless line "ExcludeFromSelect" does not match empty or literal ID.
            arch = 0x4444_4444;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z("ExcludeFromSelect").as_ptr(), hinf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x4444_4444);

            // Closed handle returns FALSE and leaves sentinel untouched.
            SetupCloseInfFile(hinf);
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\VEN_1111&DEV_0001").as_ptr(), hinf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x4444_4444);

            // INF without [ControlFlags] returns FALSE.
            let h_nocf = SetupOpenInfFileW(
                to_wide_z(&nocf_inf).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(h_nocf, INVALID_HANDLE_VALUE);
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\ANY").as_ptr(), h_nocf, &mut arch),
                FALSE
            );
            assert_eq!(arch, 0x4444_4444);
            SetupCloseInfFile(h_nocf);

            // Wildcard "*" matches arbitrary IDs and NULL DeviceId before dereferencing.
            let h_wild = SetupOpenInfFileW(
                to_wide_z(&wild_inf).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(h_wild, INVALID_HANDLE_VALUE);
            arch = 77;
            assert_eq!(ShouldDeviceBeExcluded(null(), h_wild, &mut arch), TRUE);
            assert_eq!(arch, FALSE);
            SetupCloseInfFile(h_wild);

            let h_wild_always = SetupOpenInfFileW(
                to_wide_z(&wild_always_arch).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(h_wild_always, INVALID_HANDLE_VALUE);
            arch = 0;
            assert_eq!(ShouldDeviceBeExcluded(null(), h_wild_always, &mut arch), TRUE);
            assert_eq!(arch, TRUE);
            SetupCloseInfFile(h_wild_always);
        }
    }

    #[test]
    fn should_device_be_excluded_integrates_with_live_guest_device_tree() {
        let mut mount = TestMount::new();
        let gpu_pci = primary_display_adapter().pci_id;
        let guest_hwid = r"ROOT\DEV110_LIVE_HWID";
        let inf_text = format!(
            "[Version]\r\n\
             Signature=\"$Windows NT$\"\r\n\
             [ControlFlags]\r\n\
             ExcludeFromSelect.NTamd64 = {guest_hwid}\r\n\
             AlwaysExcludeFromSelect = {gpu_pci}\r\n"
        );
        let inf_path = mount.write("dev110_tree.inf", inf_text.as_bytes());

        unsafe {
            let class_guid: [u8; 16] = [
                0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe,
                0x0f, 0x10,
            ];
            let set = SetupDiCreateDeviceInfoList(class_guid.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            let mut dev = [0u8; 32];
            dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            let name = to_wide_z("Dev110LiveNode");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    name.as_ptr(),
                    class_guid.as_ptr(),
                    null(),
                    null_mut(),
                    1,
                    dev.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            let devinst = u32::from_le_bytes(dev[20..24].try_into().unwrap());
            assert_ne!(devinst, 0);

            // Publish REG_MULTI_SZ HardwareID on the live guest devnode and read it back.
            let mut msz = encode_wide_z_bytes(guest_hwid);
            msz.extend_from_slice(&0u16.to_le_bytes());
            assert_eq!(
                CM_Set_DevNode_Registry_PropertyW(
                    devinst,
                    CM_DRP_HARDWAREID,
                    msz.as_ptr(),
                    msz.len() as u32,
                    0,
                ),
                CR_SUCCESS
            );
            let mut ty = 0u32;
            let mut buf = [0u8; 256];
            let mut len = buf.len() as u32;
            assert_eq!(
                CM_Get_DevNode_Registry_PropertyW(
                    devinst,
                    CM_DRP_HARDWAREID,
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len,
                    0,
                ),
                CR_SUCCESS
            );
            let live_id = from_wide(buf.as_ptr().cast::<u16>());
            assert_eq!(live_id, guest_hwid);

            let hinf = SetupOpenInfFileW(
                to_wide_z(&inf_path).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(hinf, INVALID_HANDLE_VALUE);

            let mut arch = 0;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(&live_id).as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, TRUE);

            arch = 77;
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(&gpu_pci).as_ptr(), hinf, &mut arch),
                TRUE
            );
            assert_eq!(arch, FALSE);

            SetupCloseInfFile(hinf);
            assert_eq!(SetupDiRemoveDevice(set, dev.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn should_device_be_excluded_handles_errors_unaligned_and_guard_pages() {
        let mut mount = TestMount::new();
        let inf_path = mount.write(
            "dev110_guard.inf",
            concat!(
                "[Version]\r\n",
                "Signature=\"$Windows NT$\"\r\n",
                "[ControlFlags]\r\n",
                "ExcludeFromSelect.NTamd64 = PCI\\GUARD_TARGET\r\n",
            )
            .as_bytes(),
        );

        unsafe {
            let hinf = SetupOpenInfFileW(
                to_wide_z(&inf_path).as_ptr(),
                null(),
                INF_STYLE_WIN4,
                null_mut(),
            );
            assert_ne!(hinf, INVALID_HANDLE_VALUE);

            // Invalid handle / NULL DeviceId rejections.
            let mut arch: BOOL = 0x1234_5678;
            let hit_w = to_wide_z(r"PCI\GUARD_TARGET");
            assert_eq!(ShouldDeviceBeExcluded(hit_w.as_ptr(), null_mut(), &mut arch), FALSE);
            assert_eq!(ShouldDeviceBeExcluded(hit_w.as_ptr(), INVALID_HANDLE_VALUE, &mut arch), FALSE);
            assert_eq!(ShouldDeviceBeExcluded(hit_w.as_ptr(), 0xDEAD_0001usize as HANDLE, &mut arch), FALSE);
            assert_eq!(ShouldDeviceBeExcluded(null(), hinf, &mut arch), FALSE);
            assert_eq!(arch, 0x1234_5678);

            // Odd-aligned (+1) DeviceId and ArchitectureOnly buffers with canary bytes.
            let hit_bytes = encode_wide_z_bytes(r"pci\guard_target");
            let mut odd_id = vec![0xA5u8; 1 + hit_bytes.len() + 1];
            odd_id[1..1 + hit_bytes.len()].copy_from_slice(&hit_bytes);
            let mut odd_out = [0x5Au8; 1 + size_of::<BOOL>() + 1];
            assert_eq!(
                ShouldDeviceBeExcluded(
                    odd_id.as_ptr().add(1).cast::<u16>(),
                    hinf,
                    odd_out.as_mut_ptr().add(1).cast::<BOOL>(),
                ),
                TRUE
            );
            assert_eq!(odd_id[0], 0xA5);
            assert_eq!(odd_id[odd_id.len() - 1], 0xA5);
            assert_eq!(odd_out[0], 0x5A);
            assert_eq!(odd_out[odd_out.len() - 1], 0x5A);
            assert_eq!(
                odd_out.as_ptr().add(1).cast::<BOOL>().read_unaligned(),
                TRUE
            );

            // 3 contiguous 0x4000-byte pages: [0] RW, [1] PAGE_NOACCESS, [2] PAGE_READONLY.
            let base = VirtualAlloc(
                null_mut(),
                3 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());
            let noacc = base.add(PAGE_STRIDE);
            let ro = base.add(2 * PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(noacc.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);
            assert_eq!(VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot), TRUE);

            // Exact tail placement of DeviceId and ArchitectureOnly right before PAGE_NOACCESS.
            let tail_id = noacc.sub(hit_bytes.len());
            std::ptr::copy_nonoverlapping(hit_bytes.as_ptr(), tail_id, hit_bytes.len());
            let tail_out = base.add(PAGE_STRIDE - size_of::<BOOL>() - hit_bytes.len());
            assert_eq!(
                ShouldDeviceBeExcluded(tail_id.cast::<u16>(), hinf, tail_out.cast::<BOOL>()),
                TRUE
            );
            assert_eq!(tail_out.cast::<BOOL>().read_unaligned(), TRUE);

            // Exact tail placement of ArchitectureOnly at noacc - 4.
            let edge_out = noacc.sub(size_of::<BOOL>());
            edge_out.cast::<BOOL>().write_unaligned(0);
            assert_eq!(
                ShouldDeviceBeExcluded(hit_w.as_ptr(), hinf, edge_out.cast::<BOOL>()),
                TRUE
            );
            assert_eq!(edge_out.cast::<BOOL>().read_unaligned(), TRUE);

            // Guard-page rejections without faulting:
            // 1) DeviceId in PAGE_NOACCESS.
            arch = 0x2222_2222;
            assert_eq!(ShouldDeviceBeExcluded(noacc.cast::<u16>(), hinf, &mut arch), FALSE);
            assert_eq!(arch, 0x2222_2222);

            // 2) Unterminated DeviceId straddling into PAGE_NOACCESS.
            let straddle = noacc.sub(4);
            std::ptr::copy_nonoverlapping(hit_bytes.as_ptr(), straddle, 4);
            assert_eq!(ShouldDeviceBeExcluded(straddle.cast::<u16>(), hinf, &mut arch), FALSE);
            assert_eq!(arch, 0x2222_2222);

            // 3) Matching DeviceId with ArchitectureOnly in PAGE_READONLY or PAGE_NOACCESS.
            assert_eq!(ShouldDeviceBeExcluded(hit_w.as_ptr(), hinf, ro.cast::<BOOL>()), FALSE);
            assert_eq!(ShouldDeviceBeExcluded(hit_w.as_ptr(), hinf, noacc.cast::<BOOL>()), FALSE);

            // 4) Non-matching DeviceId with ArchitectureOnly in PAGE_READONLY never writes.
            assert_eq!(
                ShouldDeviceBeExcluded(to_wide_z(r"PCI\MISS").as_ptr(), hinf, ro.cast::<BOOL>()),
                FALSE
            );

            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
            SetupCloseInfFile(hinf);
        }
    }
}
