//! SHDOCVW restriction evaluation and alert helpers (`#158`, `#159`, `#160`, `#173`).
//!
//! Ordinal slots follow Wine 12.0-rc2 `dlls/shdocvw/shdocvw.spec` and
//! `include/urlmon.idl` (`URLACTION_INFODELIVERY_*`). Undocumented ordinal ABI
//! contracts and `RESTRICTIONS2` policy mappings follow Geoff Chappell's public
//! `SHDOCVW` studies (`shrestricted2`, `shisrestricted`, `shisrestricted2`,
//! `restrictions2`). Policy lookups operate exclusively on the guest-isolated
//! registry and local `urlmon` / `shell32` / `shlwapi` providers.
//! LGPL-2.1-or-later. See `THIRD_PARTY_NOTICES.md`.

use super::*;
use crate::advapi32::RegGetValueW;
use crate::com::ComPtr;
use crate::misc::{shell32, urlmon};
use std::ptr::{null_mut, read_unaligned};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const PUAF_NOUI: u32 = 0x0000_0001;
const URLACTION_INFODELIVERY_NO_ADDING_CHANNELS: u32 = 0x0000_1d00;

const KEY_EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const KEY_INFODELIVERY: &str =
    r"Software\Policies\Microsoft\Internet Explorer\Infodelivery\Restrictions";
const KEY_IE: &str = r"Software\Policies\Microsoft\Internet Explorer\Restrictions";
const KEY_IE_TOOLBARS: &str =
    r"Software\Policies\Microsoft\Internet Explorer\Toolbars\Restrictions";

/// Sorted `(restriction_id, subkey, value_name)` mapping for `SHRestricted2` /
/// `SHIsRestricted2W` (Geoff Chappell `shdocvw/api/util/restrictions2.htm`).
const RESTRICTIONS2_TABLE: &[(u32, &str, &str)] = &[
    // Series 0x00000001..=0x00000023: Windows Explorer toolbar/shell policies.
    (0x0000_0001, KEY_EXPLORER, "NoToolbarCustomize"),
    (0x0000_0002, KEY_EXPLORER, "NoBandCustomize"),
    (0x0000_0003, KEY_EXPLORER, "SmallIcons"),
    (0x0000_0004, KEY_EXPLORER, "LockIconSize"),
    (0x0000_0005, KEY_EXPLORER, "SpecifyDefaultButtons"),
    (0x0000_0006, KEY_EXPLORER, "Btn_Back"),
    (0x0000_0007, KEY_EXPLORER, "Btn_Forward"),
    (0x0000_0008, KEY_EXPLORER, "Btn_Stop"),
    (0x0000_0009, KEY_EXPLORER, "Btn_Refresh"),
    (0x0000_000a, KEY_EXPLORER, "Btn_Home"),
    (0x0000_000b, KEY_EXPLORER, "Btn_Search"),
    (0x0000_000c, KEY_EXPLORER, "Btn_History"),
    (0x0000_000d, KEY_EXPLORER, "Btn_Favorites"),
    (0x0000_000e, KEY_EXPLORER, "Btn_Folders"),
    (0x0000_000f, KEY_EXPLORER, "Btn_Fullscreen"),
    (0x0000_0010, KEY_EXPLORER, "Btn_Tools"),
    (0x0000_0011, KEY_EXPLORER, "Btn_MailNews"),
    (0x0000_0012, KEY_EXPLORER, "Btn_Size"),
    (0x0000_0013, KEY_EXPLORER, "Btn_Print"),
    (0x0000_0014, KEY_EXPLORER, "Btn_Edit"),
    (0x0000_0015, KEY_EXPLORER, "Btn_Discussions"),
    (0x0000_0016, KEY_EXPLORER, "Btn_Cut"),
    (0x0000_0017, KEY_EXPLORER, "Btn_Copy"),
    (0x0000_0018, KEY_EXPLORER, "Btn_Paste"),
    (0x0000_0019, KEY_EXPLORER, "Btn_Encoding"),
    (0x0000_001a, KEY_EXPLORER, "NoInstrumentation"),
    (0x0000_001b, KEY_EXPLORER, "NoWindowsUpdate"),
    (0x0000_001c, KEY_EXPLORER, "NoExpandedNewMenu"),
    (0x0000_001d, KEY_EXPLORER, "NoFileUrl"),
    (0x0000_001e, KEY_EXPLORER, "Btn_PrintPreview"),
    (0x0000_001f, KEY_EXPLORER, "Btn_Media"),
    (0x0000_0020, KEY_EXPLORER, "Btn_Panning"),
    (0x0000_0021, KEY_EXPLORER, "Btn_Feeds"),
    (0x0000_0022, KEY_EXPLORER, "Btn_Page"),
    (0x0000_0023, KEY_EXPLORER, "Btn_Help"),
    // Series 0x50000001..=0x50000020: Internet Explorer Infodelivery policies.
    (0x5000_0001, KEY_INFODELIVERY, "NoChannelUI"),
    (0x5000_0002, KEY_INFODELIVERY, "NoAddingChannels"),
    (0x5000_0003, KEY_INFODELIVERY, "NoEditingChannels"),
    (0x5000_0004, KEY_INFODELIVERY, "NoRemovingChannels"),
    (0x5000_0005, KEY_INFODELIVERY, "NoAddingSubscriptions"),
    (0x5000_0006, KEY_INFODELIVERY, "NoEditingSubscriptions"),
    (0x5000_0007, KEY_INFODELIVERY, "NoRemovingSubscriptions"),
    (0x5000_0008, KEY_INFODELIVERY, "NoChannelLogging"),
    (0x5000_0009, KEY_INFODELIVERY, "NoManualUpdates"),
    (0x5000_000a, KEY_INFODELIVERY, "NoScheduledUpdates"),
    (0x5000_000b, KEY_INFODELIVERY, "NoUnattendedDialing"),
    (0x5000_000c, KEY_INFODELIVERY, "NoChannelContent"),
    (0x5000_000d, KEY_INFODELIVERY, "NoSubscriptionContent"),
    (0x5000_000e, KEY_INFODELIVERY, "NoEditingScheduleGroups"),
    (0x5000_000f, KEY_INFODELIVERY, "MaxChannelSize"),
    (0x5000_0010, KEY_INFODELIVERY, "MaxSubscriptionSize"),
    (0x5000_0011, KEY_INFODELIVERY, "MaxChannelCount"),
    (0x5000_0012, KEY_INFODELIVERY, "MaxSubscriptionCount"),
    (0x5000_0013, KEY_INFODELIVERY, "MinUpdateInterval"),
    (0x5000_0014, KEY_INFODELIVERY, "UpdateExcludeBegin"),
    (0x5000_0015, KEY_INFODELIVERY, "UpdateExcludeEnd"),
    (0x5000_0016, KEY_INFODELIVERY, "UpdateInNewProcess"),
    (0x5000_0017, KEY_INFODELIVERY, "MaxWebCrawlLevels"),
    (0x5000_0018, KEY_INFODELIVERY, "MaxChannelLevels"),
    (0x5000_0019, KEY_INFODELIVERY, "NoSubscriptionPasswords"),
    (0x5000_001a, KEY_INFODELIVERY, "NoBrowserSaveWebComplete"),
    (0x5000_001b, KEY_INFODELIVERY, "NoSearchCustomization"),
    (0x5000_001c, KEY_INFODELIVERY, "NoSplash"),
    (0x5000_001d, KEY_INFODELIVERY, "NoSearchBox"),
    (0x5000_001e, KEY_INFODELIVERY, "NoChangeDefaultSearchProvider"),
    (0x5000_001f, KEY_INFODELIVERY, "AddPolicySearchProviders"),
    (0x5000_0020, KEY_INFODELIVERY, "UsePolicySearchProvidersOnly"),
    // Series 0x60000001..=0x60000026: Internet Explorer browser/toolbar policies.
    (0x6000_0001, KEY_IE, "NoFileOpen"),
    (0x6000_0002, KEY_IE, "NoFileNew"),
    (0x6000_0003, KEY_IE, "NoBrowserSaveAs"),
    (0x6000_0004, KEY_IE, "NoBrowserOptions"),
    (0x6000_0005, KEY_IE, "NoFavorites"),
    (0x6000_0006, KEY_IE, "NoSelectDownloadDir"),
    (0x6000_0007, KEY_IE, "NoBrowserContextMenu"),
    (0x6000_0008, KEY_IE, "NoBrowserClose"),
    (0x6000_0009, KEY_IE, "NoOpeninNewWnd"),
    (0x6000_000a, KEY_IE, "NoTheaterMode"),
    (0x6000_000b, KEY_IE, "NoFindFiles"),
    (0x6000_000c, KEY_IE, "NoViewSource"),
    (0x6000_000d, KEY_IE, "RestGoMenu"),
    (0x6000_000e, KEY_IE_TOOLBARS, "NoToolbarOptions"),
    (0x6000_000f, KEY_IE, "NoHelpItemTipOfTheDay"),
    (0x6000_0010, KEY_IE, "NoHelpItemNetscapeHelp"),
    (0x6000_0011, KEY_IE, "NoHelpItemTutorial"),
    (0x6000_0012, KEY_IE, "NoHelpItemSendFeedback"),
    (0x6000_0013, KEY_IE, "AlwaysPromptWhenDownload"),
    (0x6000_0014, KEY_IE, "NoNavButtons"),
    (0x6000_0015, KEY_IE, "NoHelpMenu"),
    (0x6000_0016, KEY_IE, "NoBrowserBars"),
    (0x6000_0017, KEY_IE_TOOLBARS, "NoToolBar"),
    (0x6000_0018, KEY_IE_TOOLBARS, "NoAddressBar"),
    (0x6000_0019, KEY_IE_TOOLBARS, "NoLinksBar"),
    (0x6000_0020, KEY_IE, "NoPrinting"),
    (0x6000_0021, KEY_IE, "No_LaunchMediaBar"),
    (0x6000_0022, KEY_IE, "No_MediaBarOnlineContent"),
    (0x6000_0023, KEY_IE, "NoCrashDetection"),
    (0x6000_0024, KEY_IE, "NoExtensionManagement"),
    (0x6000_0025, KEY_IE, "NoPopupManagement"),
    (0x6000_0026, KEY_IE, "NoDefaultTextSize"),
];

const _: () = {
    let mut i = 1;
    while i < RESTRICTIONS2_TABLE.len() {
        assert!(RESTRICTIONS2_TABLE[i - 1].0 < RESTRICTIONS2_TABLE[i].0);
        i += 1;
    }
};

unsafe fn read_policy_dword(root: HANDLE, subkey: &str, value: &str) -> Option<u32> {
    let key_w = strings::to_wide_z(subkey);
    let val_w = strings::to_wide_z(value);
    let mut buf = [0u8; 4];
    let mut len = buf.len() as u32;
    let status = RegGetValueW(
        root,
        key_w.as_ptr(),
        val_w.as_ptr(),
        RRF_RT_REG_DWORD | RRF_RT_REG_BINARY,
        null_mut(),
        buf.as_mut_ptr().cast(),
        &mut len,
    );
    if status == ERROR_SUCCESS && len == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

unsafe fn eval_url_infodelivery_action(rest: u32, url: LPCWSTR) -> Option<u32> {
    if !(0x5000_0002..=0x5000_0008).contains(&rest) || url.is_null() {
        return None;
    }
    let mut wide = match shell32::checked_units(url, strings::DEFAULT_MAX_STR_LEN) {
        Ok(units) if !units.is_empty() && units.len() < strings::DEFAULT_MAX_STR_LEN => units,
        _ => return None,
    };
    wide.push(0);

    let mut raw_mgr: *mut c_void = null_mut();
    if urlmon::CoInternetCreateSecurityManager(null_mut(), &mut raw_mgr, 0) < 0 {
        return None;
    }
    let mgr = ComPtr::from_raw(raw_mgr)?;
    let vt = read_unaligned(mgr.as_ptr().cast::<*const usize>());
    if vt.is_null() {
        return None;
    }
    let method = read_unaligned(vt.add(7));
    if method == 0 {
        return None;
    }

    let action = URLACTION_INFODELIVERY_NO_ADDING_CHANNELS + (rest - 0x5000_0002);
    let mut policy: u32 = 0;
    let hr = crate::call_guest9(
        method,
        [
            mgr.as_ptr() as u64,
            wide.as_ptr() as u64,
            action as u64,
            (&raw mut policy).cast::<u8>() as u64,
            4,
            0,
            0,
            PUAF_NOUI as u64,
            0,
        ],
    )? as HRESULT;
    if hr >= 0 {
        // URLPOLICY_ALLOW (0) means unrestricted; any other policy means restricted.
        Some(u32::from((policy & 0x0f) != 0))
    } else {
        None
    }
}

unsafe fn show_restricted_message_box(hwnd: HWND) {
    if let Some(ptr) = crate::lookup_ordinal("shlwapi.dll", 384) {
        let msgbox: unsafe extern "win64" fn(HWND) -> i32 = std::mem::transmute(ptr);
        let _ = msgbox(hwnd);
    }
}

/// Evaluate a `RESTRICTIONS2` policy (`SHDOCVW.#158` / `#159`).
///
/// Rejects non-zero `reserved` and unknown IDs with `0`. For infodelivery IDs
/// `0x50000002..=0x50000008` with a non-null URL, queries `IInternetSecurityManager`
/// first and falls back to the registry (`HKLM` takes precedence over `HKCU`).
pub(super) unsafe fn sh_restricted2_w(restriction: u32, url: LPCWSTR, reserved: u32) -> u32 {
    if reserved != 0 {
        return 0;
    }
    let Ok(idx) = RESTRICTIONS2_TABLE.binary_search_by_key(&restriction, |&(id, _, _)| id) else {
        return 0;
    };
    if let Some(zone_val) = eval_url_infodelivery_action(restriction, url) {
        return zone_val;
    }
    let (_, subkey, value) = RESTRICTIONS2_TABLE[idx];
    if let Some(hklm_val) = read_policy_dword(HKLM, subkey, value) {
        return hklm_val;
    }
    read_policy_dword(HKCU, subkey, value).unwrap_or(0)
}

/// `SHDOCVW.#160` (`SHIsRestricted2W`): evaluate an Internet Explorer
/// restriction and invoke `SHRestrictedMessageBox` when restricted.
pub(super) unsafe extern "win64" fn sh_is_restricted2_w(
    hwnd: HWND,
    restriction: u32,
    url: LPCWSTR,
    reserved: u32,
) -> BOOL {
    if sh_restricted2_w(restriction, url, reserved) != 0 {
        show_restricted_message_box(hwnd);
        TRUE
    } else {
        FALSE
    }
}

/// `SHDOCVW.#173` (`SHIsRestricted`): evaluate a Windows Shell restriction via
/// `SHELL32!SHRestricted` and invoke `SHRestrictedMessageBox` when restricted.
pub(super) unsafe extern "win64" fn sh_is_restricted(hwnd: HWND, rest: u32) -> BOOL {
    if shell32::SHRestricted(rest) != 0 {
        show_restricted_message_box(hwnd);
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use std::ptr::{null, write_unaligned};

    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_DWORD: u32 = 4;

    unsafe fn set_reg_dword(root: HANDLE, subkey: &str, name: &str, value: u32) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let bytes = value.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_value(root: HANDLE, subkey: &str, name: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = strings::to_wide_z(subkey);
        let name_w = strings::to_wide_z(name);
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, name_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    #[test]
    fn sh_is_restricted2_w_evaluates_hklm_precedence_zone_override_and_rejects_bad_args() {
        unsafe {
            // Ordinal-only registration check for #160 and #173.
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 160),
                Some(sh_is_restricted2_w as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "SHIsRestricted2W").is_none());
            assert_eq!(
                crate::lookup_ordinal("shdocvw.dll", 173),
                Some(sh_is_restricted as *const ())
            );
            assert!(crate::lookup("shdocvw.dll", "SHIsRestricted").is_none());

            // Negative checks: unknown ID, absent policy, and non-zero reserved.
            assert_eq!(sh_restricted2_w(0x7fff_ffff, null(), 0), 0);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x7fff_ffff, null(), 0), FALSE);
            del_reg_value(HKLM, KEY_IE, "NoFileOpen");
            del_reg_value(HKCU, KEY_IE, "NoFileOpen");
            assert_eq!(sh_restricted2_w(0x6000_0001, null(), 0), 0);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x6000_0001, null(), 0), FALSE);

            // HKCU restriction applies when HKLM is absent.
            set_reg_dword(HKCU, KEY_IE, "NoFileOpen", 1);
            assert_eq!(sh_restricted2_w(0x6000_0001, null(), 0), 1);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x6000_0001, null(), 0), TRUE);
            // Non-zero reserved must fail closed (0 / FALSE).
            assert_eq!(sh_restricted2_w(0x6000_0001, null(), 1), 0);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x6000_0001, null(), 1), FALSE);

            // HKLM takes precedence over HKCU (both non-zero override and explicit 0).
            set_reg_dword(HKLM, KEY_IE, "NoFileOpen", 3);
            assert_eq!(sh_restricted2_w(0x6000_0001, null(), 0), 3);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x6000_0001, null(), 0), TRUE);
            set_reg_dword(HKLM, KEY_IE, "NoFileOpen", 0);
            assert_eq!(sh_restricted2_w(0x6000_0001, null(), 0), 0);
            assert_eq!(sh_is_restricted2_w(null_mut(), 0x6000_0001, null(), 0), FALSE);
            del_reg_value(HKLM, KEY_IE, "NoFileOpen");
            del_reg_value(HKCU, KEY_IE, "NoFileOpen");

            // Infodelivery restriction 0x50000002 with unaligned URL and zone override.
            let zone3 = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones\3";
            del_reg_value(HKCU, zone3, "1D00");
            del_reg_value(HKLM, zone3, "1D00");
            del_reg_value(HKLM, KEY_INFODELIVERY, "NoAddingChannels");
            del_reg_value(HKCU, KEY_INFODELIVERY, "NoAddingChannels");

            let url_units = strings::to_wide_z("https://example.invalid/channel.cdf");
            let mut raw = vec![0x5au8; url_units.len() * 2 + 2];
            for (i, &u) in url_units.iter().enumerate() {
                write_unaligned(raw.as_mut_ptr().add(1 + i * 2).cast::<u16>(), u);
            }
            let unaligned_url = raw.as_ptr().add(1).cast::<u16>();

            // Absent zone policy falls back to registry value.
            set_reg_dword(HKCU, KEY_INFODELIVERY, "NoAddingChannels", 1);
            assert_eq!(
                sh_is_restricted2_w(null_mut(), 0x5000_0002, unaligned_url, 0),
                TRUE
            );
            // Zone allow (0) overrides registry policy when URL is supplied.
            set_reg_dword(HKCU, zone3, "1D00", 0);
            assert_eq!(
                sh_is_restricted2_w(null_mut(), 0x5000_0002, unaligned_url, 0),
                FALSE
            );
            // Zone disallow (3) restricts even when registry policy is absent.
            del_reg_value(HKCU, KEY_INFODELIVERY, "NoAddingChannels");
            set_reg_dword(HKCU, zone3, "1D00", 3);
            assert_eq!(
                sh_is_restricted2_w(null_mut(), 0x5000_0002, unaligned_url, 0),
                TRUE
            );
            del_reg_value(HKCU, zone3, "1D00");
        }
    }

    #[test]
    fn sh_is_restricted_delegates_to_shell32_policy_table() {
        unsafe {
            assert_eq!(sh_is_restricted(null_mut(), 0x1234_5678), FALSE);
            // 0x4000_0039 = REST_NOHARDWARETAB ("NoHardwareTab") in shell32 POLICY_TABLE.
            del_reg_value(HKCU, KEY_EXPLORER, "NoHardwareTab");
            assert_eq!(sh_is_restricted(null_mut(), 0x4000_0039), FALSE);
            set_reg_dword(HKCU, KEY_EXPLORER, "NoHardwareTab", 1);
            assert_eq!(sh_is_restricted(null_mut(), 0x4000_0039), TRUE);
            del_reg_value(HKCU, KEY_EXPLORER, "NoHardwareTab");
        }
    }
}
