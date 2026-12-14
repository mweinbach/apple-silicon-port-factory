//! Retail `mpr.dll` `#12` (`MultinetGetConnectionPerformanceW`) support.
//!
//! Verified retail Windows x64 `mpr.dll` export tables (Server 2003 / XP x64
//! `5.2.3790`, Windows 7 SP1 `6.1.7601`, Windows 10 `10.0.10240.18158` and
//! `10.0.19041`, Windows 11 `10.0.26100.1882`) agree that ordinal `#12` is
//! `MultinetGetConnectionPerformanceW`, immediately preceding `#13..#18`
//! (`MultinetGetErrorTextA/W`, `WNetAddConnection2A/W`, `WNetAddConnection3A/W`).
//!
//! All other remaining `mpr.dll` entries in `db/wine12_exports.tsv` stay withheld:
//! - `#1..#9`: undocumented/interactive UI and credential dialog internals
//!   (`DoBroadcastSystemMessage`, `DoCommandLinePrompt`, `DoPasswordDialog`,
//!   `DoProfileErrorDialog`, `ShowReconnectDialog*`, `WNetConnectionDialog2`,
//!   `WNetDisconnectDialog2`).
//! - `#19..#21`: conflicting retail x64 ordinal assignments between
//!   `10.0.10240.18158` (`WNetAddConnectionA/W`, `WNetCancelConnection2A`) and
//!   `10.0.26100.1882` (`WNetAddConnection4A/W`, `WNetAddConnectionA`).
//! - `WNetFMXEditPerm`, `WNetPropertyDialogA`: interactive UI dialogs.
//! - `WNetFMXGetPermHelp`: failure-only without a permission-editor provider
//!   (`WNetFMXGetPermCaps == 0`).
//! - `WNetGetHomeDirectoryA`: absent from retail Windows NT/7/10/11 x64 `mpr.dll`.
//! - `WNetLogonNotify`, `WNetPasswordChangeNotify`: credential management notifications.

use super::*;
use crate::kernel32::guest;
use crate::types::err;

const NET_RESOURCE_W_SIZE: usize = 48;
const NET_CONNECT_INFO_SIZE: usize = 20;

const _: () = {
    assert!(size_of::<NetResourceW>() == NET_RESOURCE_W_SIZE);
    assert!(std::mem::offset_of!(NetResourceW, lp_local_name) == 16);
    assert!(std::mem::offset_of!(NetResourceW, lp_remote_name) == 24);
    assert!(std::mem::offset_of!(NetResourceW, lp_provider) == 40);
    assert!(size_of::<NetConnectInfoStruct>() == NET_CONNECT_INFO_SIZE);
    assert!(std::mem::offset_of!(NetConnectInfoStruct, cb_structure) == 0);
    assert!(std::mem::offset_of!(NetConnectInfoStruct, dw_flags) == 4);
    assert!(std::mem::offset_of!(NetConnectInfoStruct, dw_speed) == 8);
    assert!(std::mem::offset_of!(NetConnectInfoStruct, dw_delay) == 12);
    assert!(std::mem::offset_of!(NetConnectInfoStruct, dw_opt_data_size) == 16);
};

fn ptr_field(raw: &[u8; NET_RESOURCE_W_SIZE], offset: usize) -> *const u16 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&raw[offset..offset + 8]);
    u64::from_le_bytes(bytes) as usize as *const u16
}

unsafe fn read_name(ptr: *const u16, wide: bool) -> Result<Option<String>, DWORD> {
    if ptr.is_null() {
        return Ok(None);
    }
    let name = if wide {
        guest::wide(ptr, DEFAULT_MAX_STR_LEN).map(|u| String::from_utf16_lossy(&u))
    } else {
        guest::ansi(ptr.cast(), DEFAULT_MAX_STR_LEN).map(|s| String::from_utf8_lossy(&s).into_owned())
    };
    match name {
        Ok(s) => Ok((!s.is_empty()).then_some(s)),
        Err(code) if code == err::ERROR_INVALID_PARAMETER => Err(WN_BAD_VALUE),
        Err(_) => Err(WN_BAD_POINTER),
    }
}

fn is_active_connection(local: Option<&str>, remote: Option<&str>) -> bool {
    let state = mpr_state().lock().unwrap();
    // Per Microsoft Learn MultinetGetConnectionPerformanceW: when lpLocalName
    // is specified, lpRemoteName is ignored and the redirected device is queried.
    if let Some(l) = local {
        return state.active.contains_key(&canonical_key(l));
    }
    let Some(r) = remote else {
        return false;
    };
    let direct_key = canonical_key(r);
    if state.active.contains_key(&direct_key)
        || state
            .active
            .values()
            .any(|conn| conn.remote_name.eq_ignore_ascii_case(r))
    {
        return true;
    }
    if let Some((share_root, _)) = UncPath::parse(r).and_then(|unc| unc.share_parts()) {
        let share_key = canonical_key(&share_root);
        return state.active.contains_key(&share_key)
            || state
                .active
                .values()
                .any(|conn| conn.remote_name.eq_ignore_ascii_case(&share_root));
    }
    false
}

/// Retail `mpr.dll` `#12` (`MultinetGetConnectionPerformanceW`).
pub(super) unsafe extern "win64" fn multinet_get_connection_performance_w(
    lp_net_resource: *mut NetResourceW,
    lp_net_connect_info: *mut NetConnectInfoStruct,
) -> DWORD {
    performance(lp_net_resource.cast(), lp_net_connect_info, true)
}

pub(super) unsafe fn performance(
    lp_net_resource: *const u8,
    lp_net_connect_info: *mut NetConnectInfoStruct,
    wide: bool,
) -> DWORD {
    const _: () = assert!(size_of::<NetResourceA>() == NET_RESOURCE_W_SIZE);
    if lp_net_resource.is_null() || lp_net_connect_info.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(nr_bytes) = guest::read::<NET_RESOURCE_W_SIZE>(lp_net_resource.cast()) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if !guest::writable(lp_net_connect_info, NET_CONNECT_INFO_SIZE) {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(info_bytes) = guest::read::<NET_CONNECT_INFO_SIZE>(lp_net_connect_info.cast()) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    let cb_structure =
        u32::from_le_bytes([info_bytes[0], info_bytes[1], info_bytes[2], info_bytes[3]]);
    if (cb_structure as usize) < NET_CONNECT_INFO_SIZE {
        return finish_wnet(WN_BAD_VALUE);
    }

    let local = match read_name(ptr_field(&nr_bytes, 16), wide) {
        Ok(value) => value,
        Err(code) => return finish_wnet(code),
    };
    let remote = if local.is_some() {
        None
    } else {
        match read_name(ptr_field(&nr_bytes, 24), wide) {
            Ok(value) => value,
            Err(code) => return finish_wnet(code),
        }
    };
    let provider = match read_name(ptr_field(&nr_bytes, 40), wide) {
        Ok(value) => value,
        Err(code) => return finish_wnet(code),
    };
    if let Some(ref prov) = provider {
        if !is_known_provider(prov) {
            return finish_wnet(WN_BAD_PROVIDER);
        }
    }
    if local.is_none() && remote.is_none() {
        return finish_wnet(WN_BAD_NETNAME);
    }

    notify::performance(local.as_deref(), remote.as_deref(), lp_net_connect_info, || {
        if !is_active_connection(local.as_deref(), remote.as_deref()) {
            return finish_wnet(WN_NOT_CONNECTED);
        }
        // Local mappings never initiate SMB traffic. Report the same local
        // adapter as NSI, including zero for an unreported media rate.
        let adapters = match crate::misc::nsi::interfaces::try_enumerate_interface_stats() {
            Ok(adapters) => adapters,
            Err(code) => return finish_wnet(code),
        };
        let Some(link) = adapters.iter().find(|i| i.is_loopback() && i.is_up() && i.mtu > 0) else {
            return finish_wnet(WN_NO_NETWORK);
        };
        let speed = (link.speed / 100).min(u32::MAX as u64) as u32;
        let mut out = [0u8; NET_CONNECT_INFO_SIZE];
        out[0..4].copy_from_slice(&cb_structure.to_le_bytes());
        out[4..8].copy_from_slice(&WNCON_FORNETCARD.to_le_bytes());
        out[8..12].copy_from_slice(&speed.to_le_bytes());
        out[16..20].copy_from_slice(&link.mtu.to_le_bytes());
        if guest::write(lp_net_connect_info, &out).is_err() {
            return finish_wnet(WN_BAD_POINTER);
        }
        WN_NO_ERROR
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    static MR150_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ConnGuard<'a>(&'a [&'a str]);

    impl Drop for ConnGuard<'_> {
        fn drop(&mut self) {
            for &name in self.0 {
                let w = wide(name);
                unsafe {
                    let _ = WNetCancelConnection2W(w.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE);
                }
            }
        }
    }

    fn encode_nr(local: *const u16, remote: *const u16, provider: *const u16) -> [u8; 48] {
        let mut raw = [0u8; 48];
        raw[4..8].copy_from_slice(&RESOURCETYPE_DISK.to_le_bytes());
        raw[16..24].copy_from_slice(&(local as usize as u64).to_le_bytes());
        raw[24..32].copy_from_slice(&(remote as usize as u64).to_le_bytes());
        raw[40..48].copy_from_slice(&(provider as usize as u64).to_le_bytes());
        raw
    }

    fn encode_info(cb_structure: DWORD) -> [u8; 20] {
        let mut raw = [0x5Au8; 20];
        raw[0..4].copy_from_slice(&cb_structure.to_le_bytes());
        raw
    }

    #[test]
    fn ordinal_12_resolves_and_withheld_stubs_stay_intact() {
        let target = crate::lookup("mpr.dll", "MultinetGetConnectionPerformanceW")
            .expect("MultinetGetConnectionPerformanceW export");
        assert!(!crate::is_wine_stub(target));
        assert_eq!(crate::lookup_ordinal("mpr.dll", 12), Some(target));

        for ord in (1u16..=9).chain(19..=21) {
            let thunk = crate::lookup_ordinal("mpr.dll", ord).expect("withheld ordinal thunk");
            assert!(
                crate::is_wine_stub(thunk),
                "mpr.dll!#{ord} must stay a Wine stub"
            );
        }
        for name in [
            "WNetFMXEditPerm",
            "WNetFMXGetPermHelp",
            "WNetGetHomeDirectoryA",
            "WNetLogonNotify",
            "WNetPasswordChangeNotify",
            "WNetPropertyDialogA",
        ] {
            let thunk = crate::lookup("mpr.dll", name).expect("withheld named thunk");
            assert!(
                crate::is_wine_stub(thunk),
                "mpr.dll!{name} must stay a Wine stub"
            );
        }
    }

    #[test]
    fn multinet_get_connection_performance_w_validates_guest_memory_and_resolves_connections() {
        let _lock = MR150_TEST_LOCK.lock().unwrap();
        let _guard = ConnGuard(&["M:", r"\\mr150srv\deviceless"]);

        unsafe {
            let mut nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: null_mut(),
                lp_remote_name: null_mut(),
                lp_comment: null_mut(),
                lp_provider: null_mut(),
            };
            let mut info = NetConnectInfoStruct {
                cb_structure: NET_CONNECT_INFO_SIZE as DWORD,
                dw_flags: 0,
                dw_speed: 0,
                dw_delay: 0,
                dw_opt_data_size: 0,
            };

            // Null and unmapped struct pointers -> WN_BAD_POINTER.
            assert_eq!(
                multinet_get_connection_performance_w(null_mut(), &mut info),
                WN_BAD_POINTER
            );
            assert_eq!(last_error(), WN_BAD_POINTER);
            assert_eq!(
                multinet_get_connection_performance_w(&mut nr, null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(
                multinet_get_connection_performance_w(0x1234usize as *mut NetResourceW, &mut info),
                WN_BAD_POINTER
            );
            assert_eq!(
                multinet_get_connection_performance_w(
                    &mut nr,
                    0x1234usize as *mut NetConnectInfoStruct,
                ),
                WN_BAD_POINTER
            );

            // Read-only output page -> WN_BAD_POINTER without faulting.
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            std::ptr::write_unaligned(
                ro_page.cast::<NetConnectInfoStruct>(),
                NetConnectInfoStruct {
                    cb_structure: NET_CONNECT_INFO_SIZE as DWORD,
                    dw_flags: 0,
                    dw_speed: 0,
                    dw_delay: 0,
                    dw_opt_data_size: 0,
                },
            );
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), 0);
            assert_eq!(
                multinet_get_connection_performance_w(
                    &mut nr,
                    ro_page.cast::<NetConnectInfoStruct>(),
                ),
                WN_BAD_POINTER
            );
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), 0);

            // Undersized cbStructure -> WN_BAD_VALUE, leaving buffer untouched.
            let mut raw_info = [0x5Au8; 24];
            raw_info[1..21].copy_from_slice(&encode_info(19));
            let info_ptr = raw_info.as_mut_ptr().add(1).cast::<NetConnectInfoStruct>();
            assert_eq!(
                multinet_get_connection_performance_w(&mut nr, info_ptr),
                WN_BAD_VALUE
            );
            assert_eq!(raw_info[0], 0x5A);
            assert_eq!(raw_info[5], 0x5A);
            assert_eq!(raw_info[21], 0x5A);

            // Unmapped inner string pointers -> WN_BAD_POINTER.
            raw_info[1..21].copy_from_slice(&encode_info(NET_CONNECT_INFO_SIZE as DWORD));
            let mut raw_nr = [0x5Au8; 56];
            raw_nr[1..49].copy_from_slice(&encode_nr(0x1234usize as *const u16, null(), null()));
            let nr_ptr = raw_nr.as_mut_ptr().add(1).cast::<NetResourceW>();
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_BAD_POINTER
            );
            raw_nr[1..49].copy_from_slice(&encode_nr(null(), 0x1234usize as *const u16, null()));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_BAD_POINTER
            );
            raw_nr[1..49].copy_from_slice(&encode_nr(null(), null(), 0x1234usize as *const u16));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_BAD_POINTER
            );

            // Unknown provider -> WN_BAD_PROVIDER; missing local & remote -> WN_BAD_NETNAME.
            let bad_prov = wide("UnknownProvider");
            raw_nr[1..49].copy_from_slice(&encode_nr(null(), null(), bad_prov.as_ptr()));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_BAD_PROVIDER
            );
            raw_nr[1..49].copy_from_slice(&encode_nr(null(), null(), null()));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_BAD_NETNAME
            );

            // Establish synthetic guest-local mapped drive and deviceless UNC connection.
            let mut drv_m = wide("M:");
            let mut share1 = wide(r"\\mr150srv\share1");
            let mut add_m = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: drv_m.as_mut_ptr(),
                lp_remote_name: share1.as_mut_ptr(),
                lp_comment: null_mut(),
                lp_provider: null_mut(),
            };
            assert_eq!(
                WNetAddConnection2W(&mut add_m, null(), null(), CONNECT_UPDATE_PROFILE),
                WN_SUCCESS
            );

            let mut deviceless = wide(r"\\mr150srv\deviceless");
            let mut add_unc = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: null_mut(),
                lp_remote_name: deviceless.as_mut_ptr(),
                lp_comment: null_mut(),
                lp_provider: null_mut(),
            };
            assert_eq!(
                WNetAddConnection2W(&mut add_unc, null(), null(), 0),
                WN_SUCCESS
            );

            // Odd-aligned UTF-16 lowercase local name "m:" + odd-aligned structs.
            let mut raw_local = [0x5Au8; 16];
            let m_lower = wide("m:");
            for (i, &u) in m_lower.iter().enumerate() {
                raw_local[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let odd_local_ptr = raw_local.as_ptr().add(1).cast::<u16>();
            raw_nr[1..49].copy_from_slice(&encode_nr(odd_local_ptr, null(), null()));
            raw_info[1..21].copy_from_slice(&encode_info(NET_CONNECT_INFO_SIZE as DWORD));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_NO_ERROR
            );
            assert_eq!(raw_info[0], 0x5A);
            assert_eq!(raw_info[21], 0x5A);
            let out = std::ptr::read_unaligned(info_ptr);
            assert_eq!(out.cb_structure, NET_CONNECT_INFO_SIZE as DWORD);
            assert_eq!(out.dw_flags, WNCON_FORNETCARD);
            let adapters = crate::misc::nsi::interfaces::try_enumerate_interface_stats().unwrap();
            let local = adapters.iter().find(|i| i.is_loopback() && i.is_up()).unwrap();
            assert_eq!(out.dw_speed, (local.speed / 100).min(u32::MAX as u64) as u32);
            assert_eq!(out.dw_delay, 0);
            assert_eq!(out.dw_opt_data_size, local.mtu);

            // Query by remote share and subdir (NULL lpLocalName) and known provider.
            let known_prov = wide("Microsoft Windows Network");
            let share1_sub = wide(r"\\MR150SRV\SHARE1\docs");
            for remote_w in [share1.as_slice(), share1_sub.as_slice(), deviceless.as_slice()] {
                raw_nr[1..49].copy_from_slice(&encode_nr(
                    null(),
                    remote_w.as_ptr(),
                    known_prov.as_ptr(),
                ));
                raw_info[1..21].copy_from_slice(&encode_info(NET_CONNECT_INFO_SIZE as DWORD));
                assert_eq!(
                    multinet_get_connection_performance_w(nr_ptr, info_ptr),
                    WN_NO_ERROR
                );
                let out = std::ptr::read_unaligned(info_ptr);
                assert_eq!(out.dw_flags, WNCON_FORNETCARD);
                assert_eq!(out.dw_opt_data_size, local.mtu);
            }

            // lpLocalName takes precedence over lpRemoteName when specified.
            let drv_q = wide("Q:");
            raw_nr[1..49].copy_from_slice(&encode_nr(drv_q.as_ptr(), share1.as_ptr(), null()));
            raw_info[1..21].copy_from_slice(&encode_info(NET_CONNECT_INFO_SIZE as DWORD));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_NOT_CONNECTED
            );
            assert_eq!(raw_info[5], 0x5A);

            // Disconnected remembered drive is not active -> WN_NOT_CONNECTED.
            assert_eq!(WNetCancelConnectionW(drv_m.as_ptr(), TRUE), WN_SUCCESS);
            raw_nr[1..49].copy_from_slice(&encode_nr(drv_m.as_ptr(), null(), null()));
            raw_info[1..21].copy_from_slice(&encode_info(NET_CONNECT_INFO_SIZE as DWORD));
            assert_eq!(
                multinet_get_connection_performance_w(nr_ptr, info_ptr),
                WN_NOT_CONNECTED
            );
            assert_eq!(raw_info[5], 0x5A);
        }
    }
}
