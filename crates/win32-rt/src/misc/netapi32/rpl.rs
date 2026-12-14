//! Process-local guest Remoteboot (RPL - Remote Program Load) configuration
//! database APIs (`NetRpl*`, 27 exports) in `netapi32.dll`.
//!
//! References:
//! - Windows NT SDK `lmrpl.h` (`RPL_INFO_0`, `RPL_ADAPTER_INFO_{0,1}`,
//!   `RPL_VENDOR_INFO_{0,1}`, `RPL_BOOT_INFO_{0,1,2}`,
//!   `RPL_CONFIG_INFO_{0,1,2}`, `RPL_PROFILE_INFO_{0,1,2}`,
//!   `RPL_WKSTA_INFO_{0,1,2}`, `RPL_MAX_*_LENGTH`, `BOOT_FLAGS_*`,
//!   `CONFIG_FLAGS_*`, `WKSTA_FLAGS_*`, and all `NetRpl*` prototypes).
//! - Windows NT `lmerr.h` (`NERR_Rpl*` error codes `NERR_BASE+517..541`) and
//!   `lmcons.h` (`MAX_PREFERRED_LENGTH`).
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec`.
//!
//! Scope and limits:
//! - Maintains an in-process Remoteboot configuration database (open session
//!   handles, unconfigured adapters, hardware vendors, boot blocks, OS
//!   configurations, client profiles, and workstations) in guest memory.
//! - `NetRplGetInfo` supports only public level 0 (`RPL_INFO_0`, returning
//!   `Flags = 0` per Windows NT).
//! - `NetRplSetInfo` supports only RPL_CHECK_CONFIGS under the default guest
//!   SystemRoot. No disk replacement, LANMAN.INI edits, backups or SAM updates.
//! - No DLC/NetBEUI/PXE network listeners, no diskless boot image transfer,
//!   and no `rplsvc.mdb` or `RPLFILES` writes.
//! - Remote server names in `NetRplOpen` always fail with `NERR_INVALID_COMPUTER`.

use super::*;
use crate::misc::mswsock::storage::{read, string, writable};
use std::collections::HashSet;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

// ---------------------------------------------------------------------------
// Constants & error codes (lmerr.h / lmrpl.h / winerror.h)
// ---------------------------------------------------------------------------

pub type RplHandle = LPVOID;

const NERR_RPL_WKSTA_NOT_FOUND: DWORD = NERR_BASE + 517; // 2617
const NERR_RPL_WKSTA_NAME_UNAVAILABLE: DWORD = NERR_BASE + 518; // 2618
const NERR_RPL_PROFILE_NOT_FOUND: DWORD = NERR_BASE + 520; // 2620
const NERR_RPL_PROFILE_NAME_UNAVAILABLE: DWORD = NERR_BASE + 521; // 2621
const NERR_RPL_PROFILE_NOT_EMPTY: DWORD = NERR_BASE + 522; // 2622
const NERR_RPL_CONFIG_NOT_FOUND: DWORD = NERR_BASE + 524; // 2624
const NERR_RPL_BOOT_NOT_FOUND: DWORD = NERR_BASE + 531; // 2631
const NERR_RPL_INCOMPATIBLE_PROFILE: DWORD = NERR_BASE + 532; // 2632
const NERR_RPL_ADAPTER_NAME_UNAVAILABLE: DWORD = NERR_BASE + 533; // 2633
const NERR_RPL_CONFIG_NOT_EMPTY: DWORD = NERR_BASE + 534; // 2634
const NERR_RPL_BOOT_IN_USE: DWORD = NERR_BASE + 535; // 2635
const NERR_RPL_ADAPTER_NOT_FOUND: DWORD = NERR_BASE + 537; // 2637
const NERR_RPL_VENDOR_NOT_FOUND: DWORD = NERR_BASE + 538; // 2638
const NERR_RPL_VENDOR_NAME_UNAVAILABLE: DWORD = NERR_BASE + 539; // 2639
const NERR_RPL_BOOT_NAME_UNAVAILABLE: DWORD = NERR_BASE + 540; // 2640
const NERR_RPL_CONFIG_NAME_UNAVAILABLE: DWORD = NERR_BASE + 541; // 2641

// Record flags (exact lmrpl.h values)
const BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE: DWORD = 0x0000_0001;
const BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_FALSE: DWORD = 0x0000_0002;

const CONFIG_FLAGS_ENABLED_TRUE: DWORD = 0x0000_0001;
const CONFIG_FLAGS_ENABLED_FALSE: DWORD = 0x0000_0002;
const RPL_CHECK_CONFIGS: DWORD = 0x2000_0000;
const RPL_SPECIAL_ACTIONS: DWORD = 0xf800_0000;

const PROFILE_FLAGS_DISK_PRESENT_TRUE: DWORD = 0x0000_0001;
const PROFILE_FLAGS_DISK_PRESENT_FALSE: DWORD = 0x0000_0002;

const WKSTA_FLAGS_LOGON_INPUT_REQUIRED: DWORD = 0x0000_0001;
const WKSTA_FLAGS_LOGON_INPUT_OPTIONAL: DWORD = 0x0000_0002;
const WKSTA_FLAGS_LOGON_INPUT_IMPOSSIBLE: DWORD = 0x0000_0004;
const WKSTA_FLAGS_MASK_LOGON_INPUT: DWORD = WKSTA_FLAGS_LOGON_INPUT_REQUIRED
    | WKSTA_FLAGS_LOGON_INPUT_OPTIONAL
    | WKSTA_FLAGS_LOGON_INPUT_IMPOSSIBLE;

const WKSTA_FLAGS_SHARING_TRUE: DWORD = 0x0000_0008;
const WKSTA_FLAGS_SHARING_FALSE: DWORD = 0x0000_0010;
const WKSTA_FLAGS_MASK_SHARING: DWORD = WKSTA_FLAGS_SHARING_TRUE | WKSTA_FLAGS_SHARING_FALSE;

const WKSTA_FLAGS_DHCP_TRUE: DWORD = 0x0000_0020;
const WKSTA_FLAGS_DHCP_FALSE: DWORD = 0x0000_0040;
const WKSTA_FLAGS_MASK_DHCP: DWORD = WKSTA_FLAGS_DHCP_TRUE | WKSTA_FLAGS_DHCP_FALSE;

const WKSTA_FLAGS_DELETE_TRUE: DWORD = 0x0000_0080;
const WKSTA_FLAGS_DELETE_FALSE: DWORD = 0x0000_0100;
const WKSTA_FLAGS_MASK_DELETE: DWORD = WKSTA_FLAGS_DELETE_TRUE | WKSTA_FLAGS_DELETE_FALSE;

const WKSTA_FLAGS_MASK: DWORD = WKSTA_FLAGS_MASK_LOGON_INPUT
    | WKSTA_FLAGS_MASK_SHARING
    | WKSTA_FLAGS_MASK_DHCP
    | WKSTA_FLAGS_MASK_DELETE;

// Field/table limits (exact lmrpl.h values)
const RPL_MAX_WKSTA_NAME_LENGTH: usize = 15; // MAX_COMPUTERNAME_LENGTH
const RPL_MAX_PROFILE_NAME_LENGTH: usize = 16;
const RPL_MAX_CONFIG_NAME_LENGTH: usize = 16;
const RPL_MAX_BOOT_NAME_LENGTH: usize = 12;
const RPL_ADAPTER_NAME_LENGTH: usize = 12;
const RPL_VENDOR_NAME_LENGTH: usize = 6;
const RPL_MAX_STRING_LENGTH: usize = 126;

const MAX_RPL_HANDLES: usize = 1024;
const MAX_RPL_RECORDS: usize = 512;
const HANDLE_BASE_TAG: usize = 0x5250_4C00;

// 0-based ErrorParameter field indices matching NT rplsvc table column indices
const ADAPTER_PARM_NAME: DWORD = 0;
const ADAPTER_PARM_COMMENT: DWORD = 1;
const ADAPTER_PARM_FLAGS: DWORD = 2;

const VENDOR_PARM_NAME: DWORD = 0;
const VENDOR_PARM_COMMENT: DWORD = 1;
const VENDOR_PARM_FLAGS: DWORD = 2;

const BOOT_PARM_NAME: DWORD = 0;
const BOOT_PARM_COMMENT: DWORD = 1;
const BOOT_PARM_FLAGS: DWORD = 2;
const BOOT_PARM_VENDOR_NAME: DWORD = 3;
const BOOT_PARM_BBC_FILE: DWORD = 4;

const CONFIG_PARM_NAME: DWORD = 0;
const CONFIG_PARM_COMMENT: DWORD = 1;
const CONFIG_PARM_FLAGS: DWORD = 2;
const CONFIG_PARM_BOOT_NAME: DWORD = 3;
const CONFIG_PARM_DIR_NAME: DWORD = 4;
const CONFIG_PARM_DIR_NAME2: DWORD = 5;
const CONFIG_PARM_DIR_NAME3: DWORD = 6;
const CONFIG_PARM_DIR_NAME4: DWORD = 7;
const CONFIG_PARM_FIT_SHARED: DWORD = 8;
const CONFIG_PARM_FIT_PERSONAL: DWORD = 9;

const PROFILE_PARM_NAME: DWORD = 0;
const PROFILE_PARM_COMMENT: DWORD = 1;
const PROFILE_PARM_CONFIG_NAME: DWORD = 2;
const PROFILE_PARM_BOOT_NAME: DWORD = 3;
const PROFILE_PARM_FIT_SHARED: DWORD = 4;
const PROFILE_PARM_FIT_PERSONAL: DWORD = 5;
const PROFILE_PARM_FLAGS: DWORD = 6;

const WKSTA_PARM_NAME: DWORD = 0;
const WKSTA_PARM_COMMENT: DWORD = 1;
const WKSTA_PARM_PROFILE_NAME: DWORD = 2;
const WKSTA_PARM_BOOT_NAME: DWORD = 3;
const WKSTA_PARM_FIT_FILE: DWORD = 4;
const WKSTA_PARM_ADAPTER_NAME: DWORD = 5;
const WKSTA_PARM_FLAGS: DWORD = 9;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) struct layouts (lmrpl.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplInfo0 {
    pub flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplAdapterInfo0 {
    pub adapter_name: LPWSTR,
    pub adapter_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplAdapterInfo1 {
    pub adapter_name: LPWSTR,
    pub adapter_comment: LPWSTR,
    pub flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplVendorInfo0 {
    pub vendor_name: LPWSTR,
    pub vendor_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplVendorInfo1 {
    pub vendor_name: LPWSTR,
    pub vendor_comment: LPWSTR,
    pub flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplBootInfo0 {
    pub boot_name: LPWSTR,
    pub boot_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplBootInfo1 {
    pub boot_name: LPWSTR,
    pub boot_comment: LPWSTR,
    pub flags: DWORD,
    pub vendor_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplBootInfo2 {
    pub boot_name: LPWSTR,
    pub boot_comment: LPWSTR,
    pub flags: DWORD,
    pub vendor_name: LPWSTR,
    pub bbc_file: LPWSTR,
    pub window_size: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplConfigInfo0 {
    pub config_name: LPWSTR,
    pub config_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplConfigInfo1 {
    pub config_name: LPWSTR,
    pub config_comment: LPWSTR,
    pub flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplConfigInfo2 {
    pub config_name: LPWSTR,
    pub config_comment: LPWSTR,
    pub flags: DWORD,
    pub boot_name: LPWSTR,
    pub dir_name: LPWSTR,
    pub dir_name2: LPWSTR,
    pub dir_name3: LPWSTR,
    pub dir_name4: LPWSTR,
    pub fit_shared: LPWSTR,
    pub fit_personal: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplProfileInfo0 {
    pub profile_name: LPWSTR,
    pub profile_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplProfileInfo1 {
    pub profile_name: LPWSTR,
    pub profile_comment: LPWSTR,
    pub flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplProfileInfo2 {
    pub profile_name: LPWSTR,
    pub profile_comment: LPWSTR,
    pub flags: DWORD,
    pub config_name: LPWSTR,
    pub boot_name: LPWSTR,
    pub fit_shared: LPWSTR,
    pub fit_personal: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplWkstaInfo0 {
    pub wksta_name: LPWSTR,
    pub wksta_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplWkstaInfo1 {
    pub wksta_name: LPWSTR,
    pub wksta_comment: LPWSTR,
    pub flags: DWORD,
    pub profile_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RplWkstaInfo2 {
    pub wksta_name: LPWSTR,
    pub wksta_comment: LPWSTR,
    pub flags: DWORD,
    pub profile_name: LPWSTR,
    pub boot_name: LPWSTR,
    pub fit_file: LPWSTR,
    pub adapter_name: LPWSTR,
    pub tcpip_address: DWORD,
    pub tcpip_subnet: DWORD,
    pub tcpip_gateway: DWORD,
}

const _: () = {
    assert!(size_of::<RplInfo0>() == 4);

    assert!(size_of::<RplAdapterInfo0>() == 16);
    assert!(offset_of!(RplAdapterInfo0, adapter_comment) == 8);
    assert!(size_of::<RplAdapterInfo1>() == 24);
    assert!(offset_of!(RplAdapterInfo1, flags) == 16);

    assert!(size_of::<RplVendorInfo0>() == 16);
    assert!(offset_of!(RplVendorInfo0, vendor_comment) == 8);
    assert!(size_of::<RplVendorInfo1>() == 24);
    assert!(offset_of!(RplVendorInfo1, flags) == 16);

    assert!(size_of::<RplBootInfo0>() == 16);
    assert!(offset_of!(RplBootInfo0, boot_comment) == 8);
    assert!(size_of::<RplBootInfo1>() == 32);
    assert!(offset_of!(RplBootInfo1, boot_comment) == 8);
    assert!(offset_of!(RplBootInfo1, flags) == 16);
    assert!(offset_of!(RplBootInfo1, vendor_name) == 24);
    assert!(size_of::<RplBootInfo2>() == 48);
    assert!(offset_of!(RplBootInfo2, boot_comment) == 8);
    assert!(offset_of!(RplBootInfo2, flags) == 16);
    assert!(offset_of!(RplBootInfo2, vendor_name) == 24);
    assert!(offset_of!(RplBootInfo2, bbc_file) == 32);
    assert!(offset_of!(RplBootInfo2, window_size) == 40);

    assert!(size_of::<RplConfigInfo0>() == 16);
    assert!(size_of::<RplConfigInfo1>() == 24);
    assert!(size_of::<RplConfigInfo2>() == 80);
    assert!(offset_of!(RplConfigInfo2, boot_name) == 24);
    assert!(offset_of!(RplConfigInfo2, dir_name) == 32);
    assert!(offset_of!(RplConfigInfo2, dir_name2) == 40);
    assert!(offset_of!(RplConfigInfo2, dir_name3) == 48);
    assert!(offset_of!(RplConfigInfo2, dir_name4) == 56);
    assert!(offset_of!(RplConfigInfo2, fit_shared) == 64);
    assert!(offset_of!(RplConfigInfo2, fit_personal) == 72);

    assert!(size_of::<RplProfileInfo0>() == 16);
    assert!(size_of::<RplProfileInfo1>() == 24);
    assert!(size_of::<RplProfileInfo2>() == 56);
    assert!(offset_of!(RplProfileInfo2, config_name) == 24);
    assert!(offset_of!(RplProfileInfo2, boot_name) == 32);
    assert!(offset_of!(RplProfileInfo2, fit_shared) == 40);
    assert!(offset_of!(RplProfileInfo2, fit_personal) == 48);

    assert!(size_of::<RplWkstaInfo0>() == 16);
    assert!(size_of::<RplWkstaInfo1>() == 32);
    assert!(offset_of!(RplWkstaInfo1, profile_name) == 24);
    assert!(size_of::<RplWkstaInfo2>() == 72);
    assert!(offset_of!(RplWkstaInfo2, boot_name) == 32);
    assert!(offset_of!(RplWkstaInfo2, fit_file) == 40);
    assert!(offset_of!(RplWkstaInfo2, adapter_name) == 48);
    assert!(offset_of!(RplWkstaInfo2, tcpip_address) == 56);
    assert!(offset_of!(RplWkstaInfo2, tcpip_subnet) == 60);
    assert!(offset_of!(RplWkstaInfo2, tcpip_gateway) == 64);
};

// ---------------------------------------------------------------------------
// Process-local Remoteboot database state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AdapterRecord {
    adapter_name: String,
    adapter_comment: Option<String>,
    flags: DWORD,
}

#[derive(Clone, Debug)]
struct VendorRecord {
    vendor_name: String,
    vendor_comment: Option<String>,
    flags: DWORD,
}

#[derive(Clone, Debug)]
struct BootRecord {
    boot_name: String,
    boot_comment: Option<String>,
    flags: DWORD,
    vendor_name: String,
    bbc_file: String,
    window_size: DWORD,
}

#[derive(Clone, Debug)]
struct ConfigRecord {
    config_name: String,
    config_comment: Option<String>,
    flags: DWORD,
    boot_name: String,
    dir_name: String,
    dir_name2: String,
    dir_name3: Option<String>,
    dir_name4: Option<String>,
    fit_shared: String,
    fit_personal: String,
}

#[derive(Clone, Debug)]
struct ProfileRecord {
    profile_name: String,
    profile_comment: Option<String>,
    flags: DWORD,
    config_name: String,
    boot_name: String,
    fit_shared: String,
    fit_personal: String,
}

#[derive(Clone, Debug)]
struct WkstaRecord {
    wksta_name: String,
    wksta_comment: Option<String>,
    flags: DWORD,
    profile_name: String,
    boot_name: String,
    fit_file: String,
    adapter_name: String,
    tcpip_address: DWORD,
    tcpip_subnet: DWORD,
    tcpip_gateway: DWORD,
}

struct RplState {
    next_handle_seq: usize,
    handles: HashSet<usize>,
    adapters: Vec<AdapterRecord>,
    vendors: Vec<VendorRecord>,
    boots: Vec<BootRecord>,
    configs: Vec<ConfigRecord>,
    profiles: Vec<ProfileRecord>,
    wkstas: Vec<WkstaRecord>,
}

impl Default for RplState {
    fn default() -> Self {
        Self {
            next_handle_seq: 1,
            handles: HashSet::new(),
            adapters: Vec::new(),
            vendors: Vec::new(),
            boots: Vec::new(),
            configs: Vec::new(),
            profiles: Vec::new(),
            wkstas: Vec::new(),
        }
    }
}

impl RplState {
    fn check_handle(&self, handle: RplHandle) -> Result<(), DWORD> {
        let raw = handle as usize;
        if raw != 0 && self.handles.contains(&raw) {
            Ok(())
        } else {
            Err(ERROR_INVALID_HANDLE)
        }
    }

    fn has_vendor(&self, vendor_name: &str) -> bool {
        self.vendors
            .iter()
            .any(|v| v.vendor_name.eq_ignore_ascii_case(vendor_name))
    }

    fn has_boot_for_vendor(&self, boot_name: &str, vendor_name: &str) -> bool {
        self.boots.iter().any(|b| {
            b.boot_name.eq_ignore_ascii_case(boot_name)
                && b.vendor_name.eq_ignore_ascii_case(vendor_name)
        })
    }

    fn find_config(&self, config_name: &str) -> Option<&ConfigRecord> {
        self.configs
            .iter()
            .find(|c| c.config_name.eq_ignore_ascii_case(config_name))
    }

    fn find_profile(&self, profile_name: &str) -> Option<&ProfileRecord> {
        self.profiles
            .iter()
            .find(|p| p.profile_name.eq_ignore_ascii_case(profile_name))
    }

    fn find_wksta(&self, wksta_name: &str) -> Option<&WkstaRecord> {
        self.wkstas
            .iter()
            .find(|w| w.wksta_name.eq_ignore_ascii_case(wksta_name))
    }

    fn adapter_in_use_by_wksta(&self, adapter_name: &str, ignore_idx: Option<usize>) -> bool {
        self.wkstas.iter().enumerate().any(|(idx, w)| {
            Some(idx) != ignore_idx && w.adapter_name.eq_ignore_ascii_case(adapter_name)
        })
    }
}

fn rpl_state() -> &'static Mutex<RplState> {
    static STATE: OnceLock<Mutex<RplState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RplState::default()))
}

fn check_open_handle(handle: RplHandle) -> Result<(), DWORD> {
    let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    state.check_handle(handle)
}

// ---------------------------------------------------------------------------
// Validation & buffer helpers
// ---------------------------------------------------------------------------

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20)
}

unsafe fn set_parm_err(err_parm: *mut DWORD, idx: DWORD) {
    if !err_parm.is_null() {
        err_parm.write_unaligned(idx);
    }
}

unsafe fn check_opt_err_parm(err_parm: *mut DWORD) -> Result<(), DWORD> {
    if !err_parm.is_null() && writable(err_parm, 1).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn read_hex_id(ptr: LPCWSTR, expected_len: usize) -> Result<String, ()> {
    if ptr.is_null() {
        return Err(());
    }
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    if text.len() != expected_len || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(());
    }
    Ok(text.to_ascii_uppercase())
}

unsafe fn read_record_name(ptr: LPCWSTR, max_len: usize) -> Result<String, ()> {
    if ptr.is_null() {
        return Err(());
    }
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    let units = text.encode_utf16().count();
    if units == 0
        || units > max_len
        || text.starts_with('.')
        || has_control_chars(&text)
        || text.chars().any(|c| {
            c.is_whitespace() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(());
    }
    Ok(text.to_ascii_uppercase())
}

unsafe fn read_opt_comment(ptr: LPCWSTR) -> Result<Option<String>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    if text.encode_utf16().count() > RPL_MAX_STRING_LENGTH || has_control_chars(&text) {
        return Err(());
    }
    Ok(Some(text))
}

unsafe fn read_rel_path(ptr: LPCWSTR) -> Result<String, ()> {
    if ptr.is_null() {
        return Err(());
    }
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    let units = text.encode_utf16().count();
    let first = text.chars().next().ok_or(())?;
    if units > RPL_MAX_STRING_LENGTH
        || first.is_whitespace()
        || matches!(first, '.' | '\\' | '/')
        || has_control_chars(&text)
        || text
            .chars()
            .any(|c| matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        || text
            .split(['\\', '/'])
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(());
    }
    Ok(text)
}

unsafe fn read_opt_rel_path(ptr: LPCWSTR) -> Result<Option<String>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_rel_path(ptr).map(Some)
}

fn ensure_fit_extension(path: &str) -> Result<String, DWORD> {
    if let Some(dot) = path.rfind('.') {
        if !path[dot..].contains(['\\', '/']) {
            return Ok(path.to_string());
        }
    }
    let mut with_ext = String::with_capacity(path.len() + 4);
    with_ext.push_str(path);
    with_ext.push_str(".FIT");
    if with_ext.encode_utf16().count() > RPL_MAX_STRING_LENGTH {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(with_ext)
}

fn valid_boot_add_flags(flags: DWORD) -> bool {
    matches!(
        flags,
        BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE | BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_FALSE
    )
}

fn valid_config_add_flags(flags: DWORD) -> bool {
    matches!(
        flags,
        0 | CONFIG_FLAGS_ENABLED_TRUE | CONFIG_FLAGS_ENABLED_FALSE
    )
}

fn valid_wksta_add_flags(flags: DWORD) -> bool {
    if flags & !WKSTA_FLAGS_MASK != 0 {
        return false;
    }
    matches!(
        flags & WKSTA_FLAGS_MASK_LOGON_INPUT,
        WKSTA_FLAGS_LOGON_INPUT_REQUIRED
            | WKSTA_FLAGS_LOGON_INPUT_OPTIONAL
            | WKSTA_FLAGS_LOGON_INPUT_IMPOSSIBLE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_SHARING,
        WKSTA_FLAGS_SHARING_TRUE | WKSTA_FLAGS_SHARING_FALSE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_DHCP,
        WKSTA_FLAGS_DHCP_TRUE | WKSTA_FLAGS_DHCP_FALSE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_DELETE,
        WKSTA_FLAGS_DELETE_TRUE | WKSTA_FLAGS_DELETE_FALSE
    )
}

fn valid_wksta_set_flags(flags: DWORD) -> bool {
    if flags & !WKSTA_FLAGS_MASK != 0 {
        return false;
    }
    matches!(
        flags & WKSTA_FLAGS_MASK_LOGON_INPUT,
        0 | WKSTA_FLAGS_LOGON_INPUT_REQUIRED
            | WKSTA_FLAGS_LOGON_INPUT_OPTIONAL
            | WKSTA_FLAGS_LOGON_INPUT_IMPOSSIBLE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_SHARING,
        0 | WKSTA_FLAGS_SHARING_TRUE | WKSTA_FLAGS_SHARING_FALSE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_DHCP,
        0 | WKSTA_FLAGS_DHCP_TRUE | WKSTA_FLAGS_DHCP_FALSE
    ) && matches!(
        flags & WKSTA_FLAGS_MASK_DELETE,
        0 | WKSTA_FLAGS_DELETE_TRUE | WKSTA_FLAGS_DELETE_FALSE
    )
}

fn merge_wksta_flags(existing: DWORD, update: DWORD) -> DWORD {
    let logon = if (update & WKSTA_FLAGS_MASK_LOGON_INPUT) != 0 {
        update & WKSTA_FLAGS_MASK_LOGON_INPUT
    } else {
        existing & WKSTA_FLAGS_MASK_LOGON_INPUT
    };
    let sharing = if (update & WKSTA_FLAGS_MASK_SHARING) != 0 {
        update & WKSTA_FLAGS_MASK_SHARING
    } else {
        existing & WKSTA_FLAGS_MASK_SHARING
    };
    let dhcp = if (update & WKSTA_FLAGS_MASK_DHCP) != 0 {
        update & WKSTA_FLAGS_MASK_DHCP
    } else {
        existing & WKSTA_FLAGS_MASK_DHCP
    };
    let del = if (update & WKSTA_FLAGS_MASK_DELETE) != 0 {
        update & WKSTA_FLAGS_MASK_DELETE
    } else {
        existing & WKSTA_FLAGS_MASK_DELETE
    };
    logon | sharing | dhcp | del
}

fn opt_wstr_bytes(opt: &Option<String>) -> usize {
    opt.as_deref().map_or(0, wstr_bytes)
}

unsafe fn push_opt_wstr(p: &mut NetBufPacker, opt: &Option<String>) -> LPWSTR {
    match opt {
        Some(s) => p.push_wstr(s),
        None => null_mut(),
    }
}

unsafe fn validate_enum_outs(
    bufptr: *mut *mut u8,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> Result<usize, DWORD> {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resumehandle.is_null() && writable(resumehandle, 1).is_err())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let start = if resumehandle.is_null() {
        0usize
    } else {
        resumehandle.read_unaligned() as usize
    };
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    Ok(start)
}

unsafe fn finish_enum(
    packed: (*mut u8, usize),
    start: usize,
    remaining_len: usize,
    bufptr: *mut *mut u8,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let (ptr, count) = packed;
    let total = remaining_len as DWORD;
    totalentries.write_unaligned(total);
    if remaining_len == 0 {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    bufptr.write_unaligned(ptr);
    entriesread.write_unaligned(count as DWORD);
    if count < remaining_len {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

// ---------------------------------------------------------------------------
// Buffer packers per entity and info level
// ---------------------------------------------------------------------------

unsafe fn pack_service_info0() -> Result<*mut u8, DWORD> {
    let width = size_of::<RplInfo0>();
    let p = NetBufPacker::alloc(width, width)?;
    p.base()
        .cast::<RplInfo0>()
        .write_unaligned(RplInfo0 { flags: 0 });
    p.finish()
}

fn adapter_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplAdapterInfo0>()),
        1 => Ok(size_of::<RplAdapterInfo1>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

unsafe fn pack_adapter_rows(
    rows: &[AdapterRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = adapter_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = width
            .checked_add(wstr_bytes(&row.adapter_name))
            .and_then(|v| v.checked_add(opt_wstr_bytes(&row.adapter_comment)))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let name = p.push_wstr(&row.adapter_name);
        let comment = push_opt_wstr(&mut p, &row.adapter_comment);
        match level {
            0 => slot
                .cast::<RplAdapterInfo0>()
                .write_unaligned(RplAdapterInfo0 {
                    adapter_name: name,
                    adapter_comment: comment,
                }),
            1 => slot
                .cast::<RplAdapterInfo1>()
                .write_unaligned(RplAdapterInfo1 {
                    adapter_name: name,
                    adapter_comment: comment,
                    flags: row.flags,
                }),
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn vendor_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplVendorInfo0>()),
        1 => Ok(size_of::<RplVendorInfo1>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

unsafe fn pack_vendor_rows(
    rows: &[VendorRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = vendor_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = width
            .checked_add(wstr_bytes(&row.vendor_name))
            .and_then(|v| v.checked_add(opt_wstr_bytes(&row.vendor_comment)))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let name = p.push_wstr(&row.vendor_name);
        let comment = push_opt_wstr(&mut p, &row.vendor_comment);
        match level {
            0 => slot
                .cast::<RplVendorInfo0>()
                .write_unaligned(RplVendorInfo0 {
                    vendor_name: name,
                    vendor_comment: comment,
                }),
            1 => slot
                .cast::<RplVendorInfo1>()
                .write_unaligned(RplVendorInfo1 {
                    vendor_name: name,
                    vendor_comment: comment,
                    flags: row.flags,
                }),
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn boot_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplBootInfo0>()),
        1 => Ok(size_of::<RplBootInfo1>()),
        2 => Ok(size_of::<RplBootInfo2>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

fn boot_row_bytes(row: &BootRecord, level: DWORD, width: usize) -> Option<usize> {
    let base = width
        .checked_add(wstr_bytes(&row.boot_name))?
        .checked_add(opt_wstr_bytes(&row.boot_comment))?;
    match level {
        0 => Some(base),
        1 => base.checked_add(wstr_bytes(&row.vendor_name)),
        2 => base
            .checked_add(wstr_bytes(&row.vendor_name))?
            .checked_add(wstr_bytes(&row.bbc_file)),
        _ => None,
    }
}

unsafe fn pack_boot_rows(
    rows: &[BootRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = boot_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = boot_row_bytes(row, level, width).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let boot_name = p.push_wstr(&row.boot_name);
        let boot_comment = push_opt_wstr(&mut p, &row.boot_comment);
        match level {
            0 => slot.cast::<RplBootInfo0>().write_unaligned(RplBootInfo0 {
                boot_name,
                boot_comment,
            }),
            1 => {
                let vendor_name = p.push_wstr(&row.vendor_name);
                slot.cast::<RplBootInfo1>().write_unaligned(RplBootInfo1 {
                    boot_name,
                    boot_comment,
                    flags: row.flags,
                    vendor_name,
                });
            }
            2 => {
                let vendor_name = p.push_wstr(&row.vendor_name);
                let bbc_file = p.push_wstr(&row.bbc_file);
                slot.cast::<RplBootInfo2>().write_unaligned(RplBootInfo2 {
                    boot_name,
                    boot_comment,
                    flags: row.flags,
                    vendor_name,
                    bbc_file,
                    window_size: row.window_size,
                });
            }
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn config_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplConfigInfo0>()),
        1 => Ok(size_of::<RplConfigInfo1>()),
        2 => Ok(size_of::<RplConfigInfo2>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

fn config_row_bytes(row: &ConfigRecord, level: DWORD, width: usize) -> Option<usize> {
    let base = width
        .checked_add(wstr_bytes(&row.config_name))?
        .checked_add(opt_wstr_bytes(&row.config_comment))?;
    match level {
        0 | 1 => Some(base),
        2 => base
            .checked_add(wstr_bytes(&row.boot_name))?
            .checked_add(wstr_bytes(&row.dir_name))?
            .checked_add(wstr_bytes(&row.dir_name2))?
            .checked_add(opt_wstr_bytes(&row.dir_name3))?
            .checked_add(opt_wstr_bytes(&row.dir_name4))?
            .checked_add(wstr_bytes(&row.fit_shared))?
            .checked_add(wstr_bytes(&row.fit_personal)),
        _ => None,
    }
}

unsafe fn pack_config_rows(
    rows: &[ConfigRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = config_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = config_row_bytes(row, level, width).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let config_name = p.push_wstr(&row.config_name);
        let config_comment = push_opt_wstr(&mut p, &row.config_comment);
        match level {
            0 => slot
                .cast::<RplConfigInfo0>()
                .write_unaligned(RplConfigInfo0 {
                    config_name,
                    config_comment,
                }),
            1 => slot
                .cast::<RplConfigInfo1>()
                .write_unaligned(RplConfigInfo1 {
                    config_name,
                    config_comment,
                    flags: row.flags,
                }),
            2 => {
                let boot_name = p.push_wstr(&row.boot_name);
                let dir_name = p.push_wstr(&row.dir_name);
                let dir_name2 = p.push_wstr(&row.dir_name2);
                let dir_name3 = push_opt_wstr(&mut p, &row.dir_name3);
                let dir_name4 = push_opt_wstr(&mut p, &row.dir_name4);
                let fit_shared = p.push_wstr(&row.fit_shared);
                let fit_personal = p.push_wstr(&row.fit_personal);
                slot.cast::<RplConfigInfo2>()
                    .write_unaligned(RplConfigInfo2 {
                        config_name,
                        config_comment,
                        flags: row.flags,
                        boot_name,
                        dir_name,
                        dir_name2,
                        dir_name3,
                        dir_name4,
                        fit_shared,
                        fit_personal,
                    });
            }
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn profile_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplProfileInfo0>()),
        1 => Ok(size_of::<RplProfileInfo1>()),
        2 => Ok(size_of::<RplProfileInfo2>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

fn profile_row_bytes(row: &ProfileRecord, level: DWORD, width: usize) -> Option<usize> {
    let base = width
        .checked_add(wstr_bytes(&row.profile_name))?
        .checked_add(opt_wstr_bytes(&row.profile_comment))?;
    match level {
        0 | 1 => Some(base),
        2 => base
            .checked_add(wstr_bytes(&row.config_name))?
            .checked_add(wstr_bytes(&row.boot_name))?
            .checked_add(wstr_bytes(&row.fit_shared))?
            .checked_add(wstr_bytes(&row.fit_personal)),
        _ => None,
    }
}

unsafe fn pack_profile_rows(
    rows: &[ProfileRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = profile_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = profile_row_bytes(row, level, width).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let profile_name = p.push_wstr(&row.profile_name);
        let profile_comment = push_opt_wstr(&mut p, &row.profile_comment);
        match level {
            0 => slot
                .cast::<RplProfileInfo0>()
                .write_unaligned(RplProfileInfo0 {
                    profile_name,
                    profile_comment,
                }),
            1 => slot
                .cast::<RplProfileInfo1>()
                .write_unaligned(RplProfileInfo1 {
                    profile_name,
                    profile_comment,
                    flags: row.flags,
                }),
            2 => {
                let config_name = p.push_wstr(&row.config_name);
                let boot_name = p.push_wstr(&row.boot_name);
                let fit_shared = p.push_wstr(&row.fit_shared);
                let fit_personal = p.push_wstr(&row.fit_personal);
                slot.cast::<RplProfileInfo2>()
                    .write_unaligned(RplProfileInfo2 {
                        profile_name,
                        profile_comment,
                        flags: row.flags,
                        config_name,
                        boot_name,
                        fit_shared,
                        fit_personal,
                    });
            }
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn wksta_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<RplWkstaInfo0>()),
        1 => Ok(size_of::<RplWkstaInfo1>()),
        2 => Ok(size_of::<RplWkstaInfo2>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

fn wksta_row_bytes(row: &WkstaRecord, level: DWORD, width: usize) -> Option<usize> {
    let base = width
        .checked_add(wstr_bytes(&row.wksta_name))?
        .checked_add(opt_wstr_bytes(&row.wksta_comment))?;
    match level {
        0 => Some(base),
        1 => base.checked_add(wstr_bytes(&row.profile_name)),
        2 => base
            .checked_add(wstr_bytes(&row.profile_name))?
            .checked_add(wstr_bytes(&row.boot_name))?
            .checked_add(wstr_bytes(&row.fit_file))?
            .checked_add(wstr_bytes(&row.adapter_name)),
        _ => None,
    }
}

unsafe fn pack_wksta_rows(
    rows: &[WkstaRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = wksta_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = wksta_row_bytes(row, level, width).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && count > 0 && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let wksta_name = p.push_wstr(&row.wksta_name);
        let wksta_comment = push_opt_wstr(&mut p, &row.wksta_comment);
        match level {
            0 => slot.cast::<RplWkstaInfo0>().write_unaligned(RplWkstaInfo0 {
                wksta_name,
                wksta_comment,
            }),
            1 => {
                let profile_name = p.push_wstr(&row.profile_name);
                slot.cast::<RplWkstaInfo1>().write_unaligned(RplWkstaInfo1 {
                    wksta_name,
                    wksta_comment,
                    flags: row.flags,
                    profile_name,
                });
            }
            2 => {
                let profile_name = p.push_wstr(&row.profile_name);
                let boot_name = p.push_wstr(&row.boot_name);
                let fit_file = p.push_wstr(&row.fit_file);
                let adapter_name = p.push_wstr(&row.adapter_name);
                slot.cast::<RplWkstaInfo2>().write_unaligned(RplWkstaInfo2 {
                    wksta_name,
                    wksta_comment,
                    flags: row.flags,
                    profile_name,
                    boot_name,
                    fit_file,
                    adapter_name,
                    tcpip_address: row.tcpip_address,
                    tcpip_subnet: row.tcpip_subnet,
                    tcpip_gateway: row.tcpip_gateway,
                });
            }
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Session & Service Info (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplOpen(
    server_name: LPCWSTR,
    server_handle: *mut RplHandle,
) -> DWORD {
    if writable(server_handle, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    server_handle.write_unaligned(null_mut());
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.handles.len() >= MAX_RPL_HANDLES {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let seq = state.next_handle_seq;
    state.next_handle_seq = seq.wrapping_add(1).max(1);
    let raw = HANDLE_BASE_TAG.wrapping_add(seq << 4);
    state.handles.insert(raw);
    server_handle.write_unaligned(raw as RplHandle);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplClose(server_handle: RplHandle) -> DWORD {
    let raw = server_handle as usize;
    if raw == 0 {
        return ERROR_INVALID_HANDLE;
    }
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.handles.remove(&raw) {
        NERR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn NetRplGetInfo(
    server_handle: RplHandle,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    match pack_service_info0() {
        Ok(ptr) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Err(code) => code,
    }
}

// NT Remoteboot service contract: lmrpl.h, service.c NetrRplSetInfo,
// setup.c RplCheckConfigs and rplmain.c RPL_DEFAULT_DIRECTORY. DirName2 was
// checked by read_rel_path on insertion. Never run or open the boot image.
fn config_availability(dir: &str) -> DWORD {
    let name = format!(
        r"{}\rpl\RPLFILES\BINFILES\{}\COMMAND.COM",
        crate::kernel32::sysinfo::WINDOWS_DIR,
        dir
    );
    if crate::path::to_host(&name).is_some_and(|p| p.is_file()) {
        CONFIG_FLAGS_ENABLED_TRUE
    } else {
        CONFIG_FLAGS_ENABLED_FALSE
    }
}

pub unsafe extern "win64" fn NetRplSetInfo(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    let Ok(info) = read(buf.cast::<RplInfo0>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if info.flags & !RPL_SPECIAL_ACTIONS != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    // Validate the entire action mask before refreshing any rows.
    if info.flags != RPL_CHECK_CONFIGS {
        return ERROR_NOT_SUPPORTED;
    }
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    for config in &mut state.configs {
        config.flags = config_availability(&config.dir_name2);
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Adapters (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplAdapterAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplAdapterInfo1>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if info.flags != 0 {
        set_parm_err(err_parm, ADAPTER_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(adapter_comment) = read_opt_comment(info.adapter_comment) else {
        set_parm_err(err_parm, ADAPTER_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(adapter_name) = read_hex_id(info.adapter_name, RPL_ADAPTER_NAME_LENGTH) else {
        set_parm_err(err_parm, ADAPTER_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state
        .adapters
        .iter()
        .any(|a| a.adapter_name.eq_ignore_ascii_case(&adapter_name))
    {
        return NERR_RPL_ADAPTER_NAME_UNAVAILABLE;
    }
    if state.adapters.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.adapters.push(AdapterRecord {
        adapter_name,
        adapter_comment,
        flags: info.flags,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplAdapterDel(
    server_handle: RplHandle,
    adapter_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let target = if adapter_name.is_null() {
        None
    } else {
        match read_hex_id(adapter_name, RPL_ADAPTER_NAME_LENGTH) {
            Ok(id) => Some(id),
            Err(()) => return ERROR_INVALID_PARAMETER,
        }
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    match target {
        None => {
            state.adapters.clear();
            NERR_SUCCESS
        }
        Some(id) => {
            let before = state.adapters.len();
            state
                .adapters
                .retain(|a| !a.adapter_name.eq_ignore_ascii_case(&id));
            if state.adapters.len() == before {
                NERR_RPL_ADAPTER_NOT_FOUND
            } else {
                NERR_SUCCESS
            }
        }
    }
}

pub unsafe extern "win64" fn NetRplAdapterEnum(
    server_handle: RplHandle,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let rows = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        if adapter_level_width(level).is_err() {
            return ERROR_INVALID_LEVEL;
        }
        state.adapters.clone()
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_adapter_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Vendors (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplVendorAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplVendorInfo1>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if info.flags != 0 {
        set_parm_err(err_parm, VENDOR_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(vendor_comment) = read_opt_comment(info.vendor_comment) else {
        set_parm_err(err_parm, VENDOR_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(vendor_name) = read_hex_id(info.vendor_name, RPL_VENDOR_NAME_LENGTH) else {
        set_parm_err(err_parm, VENDOR_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state.has_vendor(&vendor_name) {
        return NERR_RPL_VENDOR_NAME_UNAVAILABLE;
    }
    if state.vendors.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.vendors.push(VendorRecord {
        vendor_name,
        vendor_comment,
        flags: info.flags,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplVendorDel(
    server_handle: RplHandle,
    vendor_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(id) = read_hex_id(vendor_name, RPL_VENDOR_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if !state.has_vendor(&id) {
        return NERR_RPL_VENDOR_NOT_FOUND;
    }
    state
        .vendors
        .retain(|v| !v.vendor_name.eq_ignore_ascii_case(&id));
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplVendorEnum(
    server_handle: RplHandle,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let rows = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        if vendor_level_width(level).is_err() {
            return ERROR_INVALID_LEVEL;
        }
        state.vendors.clone()
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_vendor_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Boot Blocks (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplBootAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 2 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplBootInfo2>()) else {
        return ERROR_INVALID_PARAMETER;
    };

    let Ok(bbc_file) = read_rel_path(info.bbc_file) else {
        set_parm_err(err_parm, BOOT_PARM_BBC_FILE);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(vendor_name) = read_hex_id(info.vendor_name, RPL_VENDOR_NAME_LENGTH) else {
        set_parm_err(err_parm, BOOT_PARM_VENDOR_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    if !valid_boot_add_flags(info.flags) {
        set_parm_err(err_parm, BOOT_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(boot_comment) = read_opt_comment(info.boot_comment) else {
        set_parm_err(err_parm, BOOT_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(boot_name) = read_record_name(info.boot_name, RPL_MAX_BOOT_NAME_LENGTH) else {
        set_parm_err(err_parm, BOOT_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state.has_boot_for_vendor(&boot_name, &vendor_name) {
        return NERR_RPL_BOOT_NAME_UNAVAILABLE;
    }
    if state.boots.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.boots.push(BootRecord {
        boot_name,
        boot_comment,
        flags: info.flags,
        vendor_name,
        bbc_file,
        window_size: info.window_size,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplBootDel(
    server_handle: RplHandle,
    boot_name: LPCWSTR,
    vendor_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(bname) = read_record_name(boot_name, RPL_MAX_BOOT_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(vname) = read_hex_id(vendor_name, RPL_VENDOR_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if !state.has_boot_for_vendor(&bname, &vname) {
        return NERR_RPL_BOOT_NOT_FOUND;
    }
    let in_use = state
        .configs
        .iter()
        .any(|c| c.boot_name.eq_ignore_ascii_case(&bname))
        || state
            .profiles
            .iter()
            .any(|p| p.boot_name.eq_ignore_ascii_case(&bname))
        || state
            .wkstas
            .iter()
            .any(|w| w.boot_name.eq_ignore_ascii_case(&bname));
    if in_use {
        return NERR_RPL_BOOT_IN_USE;
    }
    state.boots.retain(|b| {
        !(b.boot_name.eq_ignore_ascii_case(&bname) && b.vendor_name.eq_ignore_ascii_case(&vname))
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplBootEnum(
    server_handle: RplHandle,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let rows = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        if boot_level_width(level).is_err() {
            return ERROR_INVALID_LEVEL;
        }
        state.boots.clone()
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_boot_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Configurations (3 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplConfigAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 2 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplConfigInfo2>()) else {
        return ERROR_INVALID_PARAMETER;
    };

    let Ok(fit_personal) = read_rel_path(info.fit_personal) else {
        set_parm_err(err_parm, CONFIG_PARM_FIT_PERSONAL);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(fit_shared) = read_rel_path(info.fit_shared) else {
        set_parm_err(err_parm, CONFIG_PARM_FIT_SHARED);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dir_name4) = read_opt_rel_path(info.dir_name4) else {
        set_parm_err(err_parm, CONFIG_PARM_DIR_NAME4);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dir_name3) = read_opt_rel_path(info.dir_name3) else {
        set_parm_err(err_parm, CONFIG_PARM_DIR_NAME3);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dir_name2) = read_rel_path(info.dir_name2) else {
        set_parm_err(err_parm, CONFIG_PARM_DIR_NAME2);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dir_name) = read_rel_path(info.dir_name) else {
        set_parm_err(err_parm, CONFIG_PARM_DIR_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(boot_name) = read_record_name(info.boot_name, RPL_MAX_BOOT_NAME_LENGTH) else {
        set_parm_err(err_parm, CONFIG_PARM_BOOT_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    if !valid_config_add_flags(info.flags) {
        set_parm_err(err_parm, CONFIG_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(config_comment) = read_opt_comment(info.config_comment) else {
        set_parm_err(err_parm, CONFIG_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(config_name) = read_record_name(info.config_name, RPL_MAX_CONFIG_NAME_LENGTH) else {
        set_parm_err(err_parm, CONFIG_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };

    // When Flags == 0, NT probes RPLFILES\BINFILES\<DirName2>\COMMAND.COM on disk.
    let flags = if info.flags == 0 {
        config_availability(&dir_name2)
    } else {
        info.flags
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state.find_config(&config_name).is_some() {
        return NERR_RPL_CONFIG_NAME_UNAVAILABLE;
    }
    if state.configs.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.configs.push(ConfigRecord {
        config_name,
        config_comment,
        flags,
        boot_name,
        dir_name,
        dir_name2,
        dir_name3,
        dir_name4,
        fit_shared,
        fit_personal,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplConfigDel(
    server_handle: RplHandle,
    config_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(name) = read_record_name(config_name, RPL_MAX_CONFIG_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state
        .profiles
        .iter()
        .any(|p| p.config_name.eq_ignore_ascii_case(&name))
    {
        return NERR_RPL_CONFIG_NOT_EMPTY;
    }
    if state.find_config(&name).is_none() {
        return NERR_RPL_CONFIG_NOT_FOUND;
    }
    state
        .configs
        .retain(|c| !c.config_name.eq_ignore_ascii_case(&name));
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplConfigEnum(
    server_handle: RplHandle,
    adapter_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if config_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let vendor_filter = if adapter_name.is_null() {
        None
    } else {
        match read_hex_id(adapter_name, RPL_ADAPTER_NAME_LENGTH) {
            Ok(id) => Some(id[..RPL_VENDOR_NAME_LENGTH].to_string()),
            Err(()) => return ERROR_INVALID_PARAMETER,
        }
    };

    let rows: Vec<ConfigRecord> = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        match vendor_filter {
            None => state.configs.clone(),
            Some(ref vendor) => state
                .configs
                .iter()
                .filter(|c| state.has_boot_for_vendor(&c.boot_name, vendor))
                .cloned()
                .collect(),
        }
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_config_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Profiles (6 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplProfileAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 2 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplProfileInfo2>()) else {
        return ERROR_INVALID_PARAMETER;
    };

    let Ok(opt_fit_personal) = read_opt_rel_path(info.fit_personal) else {
        set_parm_err(err_parm, PROFILE_PARM_FIT_PERSONAL);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(opt_fit_shared) = read_opt_rel_path(info.fit_shared) else {
        set_parm_err(err_parm, PROFILE_PARM_FIT_SHARED);
        return ERROR_INVALID_PARAMETER;
    };
    let opt_boot = if info.boot_name.is_null() {
        None
    } else {
        match read_record_name(info.boot_name, RPL_MAX_BOOT_NAME_LENGTH) {
            Ok(b) => Some(b),
            Err(()) => {
                set_parm_err(err_parm, PROFILE_PARM_BOOT_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    let Ok(config_name) = read_record_name(info.config_name, RPL_MAX_CONFIG_NAME_LENGTH) else {
        set_parm_err(err_parm, PROFILE_PARM_CONFIG_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    if info.flags != 0 {
        set_parm_err(err_parm, PROFILE_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(profile_comment) = read_opt_comment(info.profile_comment) else {
        set_parm_err(err_parm, PROFILE_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(profile_name) = read_record_name(info.profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        set_parm_err(err_parm, PROFILE_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    let Some(cfg) = state.find_config(&config_name).cloned() else {
        return NERR_RPL_CONFIG_NOT_FOUND;
    };
    if state.find_profile(&profile_name).is_some() {
        return NERR_RPL_PROFILE_NAME_UNAVAILABLE;
    }
    let boot_name = opt_boot.unwrap_or(cfg.boot_name);
    let fit_shared = match opt_fit_shared {
        Some(path) => path,
        None => match ensure_fit_extension(&cfg.fit_shared) {
            Ok(path) => path,
            Err(code) => return code,
        },
    };
    let fit_personal = match opt_fit_personal {
        Some(path) => path,
        None => match ensure_fit_extension(&cfg.fit_personal) {
            Ok(path) => path,
            Err(code) => return code,
        },
    };

    if state.profiles.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.profiles.push(ProfileRecord {
        profile_name,
        profile_comment,
        flags: 0,
        config_name: cfg.config_name,
        boot_name,
        fit_shared,
        fit_personal,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplProfileClone(
    server_handle: RplHandle,
    source_profile_name: LPCWSTR,
    target_profile_name: LPCWSTR,
    target_profile_comment: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(src_name) = read_record_name(source_profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dst_name) = read_record_name(target_profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(comment) = read_opt_comment(target_profile_comment) else {
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    let Some(mut cloned) = state.find_profile(&src_name).cloned() else {
        return NERR_RPL_PROFILE_NOT_FOUND;
    };
    if state.find_profile(&dst_name).is_some() {
        return NERR_RPL_PROFILE_NAME_UNAVAILABLE;
    }
    if state.profiles.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    cloned.profile_name = dst_name;
    cloned.profile_comment = comment;
    state.profiles.push(cloned);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplProfileDel(
    server_handle: RplHandle,
    profile_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(name) = read_record_name(profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state
        .wkstas
        .iter()
        .any(|w| w.profile_name.eq_ignore_ascii_case(&name))
    {
        return NERR_RPL_PROFILE_NOT_EMPTY;
    }
    if state.find_profile(&name).is_none() {
        return NERR_RPL_PROFILE_NOT_FOUND;
    }
    state
        .profiles
        .retain(|p| !p.profile_name.eq_ignore_ascii_case(&name));
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplProfileEnum(
    server_handle: RplHandle,
    adapter_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if profile_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let vendor_filter = if adapter_name.is_null() {
        None
    } else {
        match read_hex_id(adapter_name, RPL_ADAPTER_NAME_LENGTH) {
            Ok(id) => Some(id[..RPL_VENDOR_NAME_LENGTH].to_string()),
            Err(()) => return ERROR_INVALID_PARAMETER,
        }
    };

    let rows: Vec<ProfileRecord> = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        match vendor_filter {
            None => state.profiles.clone(),
            Some(ref vendor) => state
                .profiles
                .iter()
                .filter(|p| state.has_boot_for_vendor(&p.boot_name, vendor))
                .cloned()
                .collect(),
        }
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_profile_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetRplProfileGetInfo(
    server_handle: RplHandle,
    profile_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if profile_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let Ok(name) = read_record_name(profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let row = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        match state.find_profile(&name) {
            Some(p) => p.clone(),
            None => return NERR_RPL_PROFILE_NOT_FOUND,
        }
    };
    match pack_profile_rows(&[row], level, MAX_PREFERRED_LENGTH) {
        Ok((ptr, _)) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetRplProfileSetInfo(
    server_handle: RplHandle,
    profile_name: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if profile_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let Ok(lookup_name) = read_record_name(profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let (new_name_ptr, comment_ptr, flags, config_ptr, boot_ptr, fit_shared_ptr, fit_personal_ptr) =
        match level {
            0 => {
                let Ok(i) = read(buf.cast::<RplProfileInfo0>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.profile_name,
                    i.profile_comment,
                    None,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            }
            1 => {
                let Ok(i) = read(buf.cast::<RplProfileInfo1>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.profile_name,
                    i.profile_comment,
                    Some(i.flags),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            }
            2 => {
                let Ok(i) = read(buf.cast::<RplProfileInfo2>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.profile_name,
                    i.profile_comment,
                    Some(i.flags),
                    i.config_name,
                    i.boot_name,
                    i.fit_shared,
                    i.fit_personal,
                )
            }
            _ => unreachable!(),
        };

    let Ok(new_fit_personal) = read_opt_rel_path(fit_personal_ptr) else {
        set_parm_err(err_parm, PROFILE_PARM_FIT_PERSONAL);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(new_fit_shared) = read_opt_rel_path(fit_shared_ptr) else {
        set_parm_err(err_parm, PROFILE_PARM_FIT_SHARED);
        return ERROR_INVALID_PARAMETER;
    };
    let new_boot = if boot_ptr.is_null() {
        None
    } else {
        match read_record_name(boot_ptr, RPL_MAX_BOOT_NAME_LENGTH) {
            Ok(b) => Some(b),
            Err(()) => {
                set_parm_err(err_parm, PROFILE_PARM_BOOT_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    let new_config = if config_ptr.is_null() {
        None
    } else {
        match read_record_name(config_ptr, RPL_MAX_CONFIG_NAME_LENGTH) {
            Ok(c) => Some(c),
            Err(()) => {
                set_parm_err(err_parm, PROFILE_PARM_CONFIG_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    if let Some(f) = flags {
        if !matches!(
            f,
            0 | PROFILE_FLAGS_DISK_PRESENT_TRUE | PROFILE_FLAGS_DISK_PRESENT_FALSE
        ) {
            set_parm_err(err_parm, PROFILE_PARM_FLAGS);
            return ERROR_INVALID_PARAMETER;
        }
    }
    let Ok(new_comment) = read_opt_comment(comment_ptr) else {
        set_parm_err(err_parm, PROFILE_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    if !new_name_ptr.is_null() {
        match read_record_name(new_name_ptr, RPL_MAX_PROFILE_NAME_LENGTH) {
            Ok(n) if n.eq_ignore_ascii_case(&lookup_name) => {}
            _ => {
                // NT rplsvc rejects ProfileName changes with ERROR_INVALID_PARAMETER.
                set_parm_err(err_parm, PROFILE_PARM_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    }

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    let Some(idx) = state
        .profiles
        .iter()
        .position(|p| p.profile_name.eq_ignore_ascii_case(&lookup_name))
    else {
        return NERR_RPL_PROFILE_NOT_FOUND;
    };

    if let Some(ref cfg_name) = new_config {
        if !cfg_name.eq_ignore_ascii_case(&state.profiles[idx].config_name) {
            // NT rplsvc rejects ConfigName changes with ERROR_INVALID_PARAMETER.
            set_parm_err(err_parm, PROFILE_PARM_CONFIG_NAME);
            return ERROR_INVALID_PARAMETER;
        }
    }

    let profile = &mut state.profiles[idx];
    if let Some(comment) = new_comment {
        profile.profile_comment = Some(comment);
    }
    if let Some(bname) = new_boot {
        profile.boot_name = bname;
    }
    if let Some(fs) = new_fit_shared {
        profile.fit_shared = fs;
    }
    if let Some(fp) = new_fit_personal {
        profile.fit_personal = fp;
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Workstations (6 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRplWkstaAdd(
    server_handle: RplHandle,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if level != 2 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(info) = read(buf.cast::<RplWkstaInfo2>()) else {
        return ERROR_INVALID_PARAMETER;
    };

    let Ok(adapter_name) = read_hex_id(info.adapter_name, RPL_ADAPTER_NAME_LENGTH) else {
        set_parm_err(err_parm, WKSTA_PARM_ADAPTER_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(profile_name) = read_record_name(info.profile_name, RPL_MAX_PROFILE_NAME_LENGTH) else {
        set_parm_err(err_parm, WKSTA_PARM_PROFILE_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    if !valid_wksta_add_flags(info.flags) {
        set_parm_err(err_parm, WKSTA_PARM_FLAGS);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(wksta_comment) = read_opt_comment(info.wksta_comment) else {
        set_parm_err(err_parm, WKSTA_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(wksta_name) = read_record_name(info.wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        set_parm_err(err_parm, WKSTA_PARM_NAME);
        return ERROR_INVALID_PARAMETER;
    };
    let opt_boot = if info.boot_name.is_null() {
        None
    } else {
        match read_record_name(info.boot_name, RPL_MAX_BOOT_NAME_LENGTH) {
            Ok(b) => Some(b),
            Err(()) => {
                set_parm_err(err_parm, WKSTA_PARM_BOOT_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    let Ok(opt_fit) = read_opt_rel_path(info.fit_file) else {
        set_parm_err(err_parm, WKSTA_PARM_FIT_FILE);
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state.find_wksta(&wksta_name).is_some() {
        return NERR_RPL_WKSTA_NAME_UNAVAILABLE;
    }
    if state.adapter_in_use_by_wksta(&adapter_name, None) {
        return NERR_RPL_ADAPTER_NAME_UNAVAILABLE;
    }
    let Some(profile) = state.find_profile(&profile_name).cloned() else {
        return NERR_RPL_PROFILE_NOT_FOUND;
    };

    let vendor_prefix = &adapter_name[..RPL_VENDOR_NAME_LENGTH];
    let boot_name = opt_boot.unwrap_or(profile.boot_name);
    if !state.has_boot_for_vendor(&boot_name, vendor_prefix) {
        return NERR_RPL_INCOMPATIBLE_PROFILE;
    }
    let fit_file = opt_fit.unwrap_or_else(|| {
        if (info.flags & WKSTA_FLAGS_MASK_SHARING) == WKSTA_FLAGS_SHARING_TRUE {
            profile.fit_shared
        } else {
            profile.fit_personal
        }
    });

    if state.wkstas.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.wkstas.push(WkstaRecord {
        wksta_name,
        wksta_comment,
        flags: info.flags,
        profile_name: profile.profile_name,
        boot_name,
        fit_file,
        adapter_name,
        tcpip_address: info.tcpip_address,
        tcpip_subnet: info.tcpip_subnet,
        tcpip_gateway: info.tcpip_gateway,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplWkstaClone(
    server_handle: RplHandle,
    source_wksta_name: LPCWSTR,
    target_wksta_name: LPCWSTR,
    target_wksta_comment: LPCWSTR,
    target_adapter_name: LPCWSTR,
    target_tcpip_address: DWORD,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(src_name) = read_record_name(source_wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dst_name) = read_record_name(target_wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dst_adapter) = read_hex_id(target_adapter_name, RPL_ADAPTER_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(comment) = read_opt_comment(target_wksta_comment) else {
        return ERROR_INVALID_PARAMETER;
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    if state.find_wksta(&dst_name).is_some() {
        return NERR_RPL_WKSTA_NAME_UNAVAILABLE;
    }
    if state.adapter_in_use_by_wksta(&dst_adapter, None) {
        return NERR_RPL_ADAPTER_NAME_UNAVAILABLE;
    }
    let Some(mut cloned) = state.find_wksta(&src_name).cloned() else {
        return NERR_RPL_WKSTA_NOT_FOUND;
    };
    let Some(profile) = state.find_profile(&cloned.profile_name).cloned() else {
        return NERR_RPL_PROFILE_NOT_FOUND;
    };
    let vendor_prefix = &dst_adapter[..RPL_VENDOR_NAME_LENGTH];
    if !state.has_boot_for_vendor(&profile.boot_name, vendor_prefix) {
        return NERR_RPL_INCOMPATIBLE_PROFILE;
    }
    if state.wkstas.len() >= MAX_RPL_RECORDS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    cloned.wksta_name = dst_name;
    cloned.wksta_comment = comment;
    cloned.adapter_name = dst_adapter;
    cloned.tcpip_address = target_tcpip_address;
    state.wkstas.push(cloned);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetRplWkstaDel(
    server_handle: RplHandle,
    wksta_name: LPCWSTR,
) -> DWORD {
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    let Ok(name) = read_record_name(wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    let before = state.wkstas.len();
    state
        .wkstas
        .retain(|w| !w.wksta_name.eq_ignore_ascii_case(&name));
    if state.wkstas.len() == before {
        NERR_RPL_WKSTA_NOT_FOUND
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetRplWkstaEnum(
    server_handle: RplHandle,
    profile_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if wksta_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let profile_filter = if profile_name.is_null() {
        None
    } else {
        match read_record_name(profile_name, RPL_MAX_PROFILE_NAME_LENGTH) {
            Ok(name) => Some(name),
            Err(()) => return ERROR_INVALID_PARAMETER,
        }
    };

    let rows: Vec<WkstaRecord> = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        match profile_filter {
            None => state.wkstas.clone(),
            Some(ref pname) => state
                .wkstas
                .iter()
                .filter(|w| w.profile_name.eq_ignore_ascii_case(pname))
                .cloned()
                .collect(),
        }
    };
    let remaining = &rows[start.min(rows.len())..];
    match pack_wksta_rows(remaining, level, prefmaxlen) {
        Ok(packed) => finish_enum(
            packed,
            start,
            remaining.len(),
            bufptr,
            entriesread,
            totalentries,
            resumehandle,
        ),
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetRplWkstaGetInfo(
    server_handle: RplHandle,
    wksta_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if wksta_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let Ok(name) = read_record_name(wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    let row = {
        let state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(code) = state.check_handle(server_handle) {
            return code;
        }
        match state.find_wksta(&name) {
            Some(w) => w.clone(),
            None => return NERR_RPL_WKSTA_NOT_FOUND,
        }
    };
    match pack_wksta_rows(&[row], level, MAX_PREFERRED_LENGTH) {
        Ok((ptr, _)) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetRplWkstaSetInfo(
    server_handle: RplHandle,
    wksta_name: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    err_parm: *mut DWORD,
) -> DWORD {
    if let Err(code) = check_opt_err_parm(err_parm) {
        return code;
    }
    if let Err(code) = check_open_handle(server_handle) {
        return code;
    }
    if wksta_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    let Ok(lookup_name) = read_record_name(wksta_name, RPL_MAX_WKSTA_NAME_LENGTH) else {
        return ERROR_INVALID_PARAMETER;
    };
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let (new_name_ptr, comment_ptr, flags, profile_ptr, boot_ptr, fit_ptr, adapter_ptr, tcpip) =
        match level {
            0 => {
                let Ok(i) = read(buf.cast::<RplWkstaInfo0>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.wksta_name,
                    i.wksta_comment,
                    None,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    None,
                )
            }
            1 => {
                let Ok(i) = read(buf.cast::<RplWkstaInfo1>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.wksta_name,
                    i.wksta_comment,
                    Some(i.flags),
                    i.profile_name,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    None,
                )
            }
            2 => {
                let Ok(i) = read(buf.cast::<RplWkstaInfo2>()) else {
                    return ERROR_INVALID_PARAMETER;
                };
                (
                    i.wksta_name,
                    i.wksta_comment,
                    Some(i.flags),
                    i.profile_name,
                    i.boot_name,
                    i.fit_file,
                    i.adapter_name,
                    Some((i.tcpip_address, i.tcpip_subnet, i.tcpip_gateway)),
                )
            }
            _ => unreachable!(),
        };

    let Ok(new_fit) = read_opt_rel_path(fit_ptr) else {
        set_parm_err(err_parm, WKSTA_PARM_FIT_FILE);
        return ERROR_INVALID_PARAMETER;
    };
    let new_adapter = if adapter_ptr.is_null() {
        None
    } else {
        match read_hex_id(adapter_ptr, RPL_ADAPTER_NAME_LENGTH) {
            Ok(a) => Some(a),
            Err(()) => {
                set_parm_err(err_parm, WKSTA_PARM_ADAPTER_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    let new_boot = if boot_ptr.is_null() {
        None
    } else {
        match read_record_name(boot_ptr, RPL_MAX_BOOT_NAME_LENGTH) {
            Ok(b) => Some(b),
            Err(()) => {
                set_parm_err(err_parm, WKSTA_PARM_BOOT_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    let new_profile = if profile_ptr.is_null() {
        None
    } else {
        match read_record_name(profile_ptr, RPL_MAX_PROFILE_NAME_LENGTH) {
            Ok(p) => Some(p),
            Err(()) => {
                set_parm_err(err_parm, WKSTA_PARM_PROFILE_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };
    if let Some(f) = flags {
        if !valid_wksta_set_flags(f) {
            set_parm_err(err_parm, WKSTA_PARM_FLAGS);
            return ERROR_INVALID_PARAMETER;
        }
    }
    let Ok(new_comment) = read_opt_comment(comment_ptr) else {
        set_parm_err(err_parm, WKSTA_PARM_COMMENT);
        return ERROR_INVALID_PARAMETER;
    };
    let new_name = if new_name_ptr.is_null() {
        None
    } else {
        match read_record_name(new_name_ptr, RPL_MAX_WKSTA_NAME_LENGTH) {
            Ok(n) => Some(n),
            Err(()) => {
                set_parm_err(err_parm, WKSTA_PARM_NAME);
                return ERROR_INVALID_PARAMETER;
            }
        }
    };

    let mut state = rpl_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(code) = state.check_handle(server_handle) {
        return code;
    }
    let Some(idx) = state
        .wkstas
        .iter()
        .position(|w| w.wksta_name.eq_ignore_ascii_case(&lookup_name))
    else {
        return NERR_RPL_WKSTA_NOT_FOUND;
    };

    let existing = state.wkstas[idx].clone();
    let mut updated = existing.clone();

    if let Some(renamed) = new_name {
        if !renamed.eq_ignore_ascii_case(&existing.wksta_name) {
            if state.find_wksta(&renamed).is_some() {
                return NERR_RPL_WKSTA_NAME_UNAVAILABLE;
            }
            updated.wksta_name = renamed;
        }
    }
    if let Some(comment) = new_comment {
        updated.wksta_comment = Some(comment);
    }
    if let Some(f) = flags {
        updated.flags = merge_wksta_flags(existing.flags, f);
    }
    if let Some(ref adapter) = new_adapter {
        if state.adapter_in_use_by_wksta(adapter, Some(idx)) {
            return NERR_RPL_ADAPTER_NAME_UNAVAILABLE;
        }
        updated.adapter_name = adapter.clone();
    }

    let profile_changed = new_profile
        .as_ref()
        .is_some_and(|p| !p.eq_ignore_ascii_case(&existing.profile_name));
    let sharing_changed =
        (updated.flags & WKSTA_FLAGS_MASK_SHARING) != (existing.flags & WKSTA_FLAGS_MASK_SHARING);

    if profile_changed || sharing_changed {
        let target_profile_name = if profile_changed {
            new_profile.as_deref().unwrap_or(&existing.profile_name)
        } else {
            &existing.profile_name
        };
        let Some(profile) = state.find_profile(target_profile_name).cloned() else {
            return NERR_RPL_PROFILE_NOT_FOUND;
        };
        updated.profile_name = profile.profile_name;
        if profile_changed && new_boot.is_none() {
            updated.boot_name = profile.boot_name;
        }
        if new_fit.is_none() {
            updated.fit_file =
                if (updated.flags & WKSTA_FLAGS_MASK_SHARING) == WKSTA_FLAGS_SHARING_TRUE {
                    profile.fit_shared
                } else {
                    profile.fit_personal
                };
        }
    }

    if let Some(bname) = new_boot.clone() {
        updated.boot_name = bname;
    }
    if let Some(fit) = new_fit {
        updated.fit_file = fit;
    }
    if profile_changed || new_adapter.is_some() || new_boot.is_some() {
        let vendor_prefix = &updated.adapter_name[..RPL_VENDOR_NAME_LENGTH];
        if !state.has_boot_for_vendor(&updated.boot_name, vendor_prefix) {
            return NERR_RPL_INCOMPATIBLE_PROFILE;
        }
    }
    if let Some((ip, mask, gw)) = tcpip {
        updated.tcpip_address = ip;
        updated.tcpip_subnet = mask;
        updated.tcpip_gateway = gw;
    }

    state.wkstas[idx] = updated;
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit tests (kept strictly at bottom for build.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    fn reset_state() {
        *rpl_state().lock().unwrap_or_else(|e| e.into_inner()) = RplState::default();
    }

    fn wptr(buf: &mut Vec<u16>) -> LPWSTR {
        buf.as_mut_ptr()
    }

    unsafe fn read_w(ptr: LPCWSTR) -> String {
        assert!(!ptr.is_null());
        read_wide_z(ptr, 512)
    }

    #[test]
    fn rpl_open_close_and_get_info() {
        reset_state();
        unsafe {
            assert_eq!(NetRplOpen(null(), null_mut()), ERROR_INVALID_PARAMETER);
            let remote = to_wide_z(r"\\remote-rpl.invalid");
            let mut h: RplHandle = 0x1234 as RplHandle;
            assert_eq!(NetRplOpen(remote.as_ptr(), &mut h), NERR_INVALID_COMPUTER);
            assert!(h.is_null());

            // Open local handle into unaligned output slot
            let mut odd_handle = [0xAAu8; size_of::<RplHandle>() + 2];
            assert_eq!(
                NetRplOpen(null(), odd_handle.as_mut_ptr().add(1).cast::<RplHandle>()),
                NERR_SUCCESS
            );
            assert_eq!(odd_handle[0], 0xAA);
            assert_eq!(odd_handle[odd_handle.len() - 1], 0xAA);
            h = odd_handle
                .as_ptr()
                .add(1)
                .cast::<RplHandle>()
                .read_unaligned();
            assert!(!h.is_null());

            // Invalid handle is checked before level
            let mut buf: *mut u8 = 0x1 as *mut u8;
            assert_eq!(NetRplGetInfo(null_mut(), 1, &mut buf), ERROR_INVALID_HANDLE);
            assert!(buf.is_null());
            assert_eq!(NetRplGetInfo(h, 0, null_mut()), ERROR_INVALID_PARAMETER);

            // Only public level 0 (RPL_INFO_0) is valid
            assert_eq!(NetRplGetInfo(h, 1, &mut buf), ERROR_INVALID_LEVEL);
            assert!(buf.is_null());
            assert_eq!(NetRplGetInfo(h, 0, &mut buf), NERR_SUCCESS);
            let info0 = buf.cast::<RplInfo0>().read_unaligned();
            assert_eq!(info0.flags, 0);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Close and verify double-close + stale handle rejection
            assert_eq!(NetRplClose(h), NERR_SUCCESS);
            assert_eq!(NetRplClose(h), ERROR_INVALID_HANDLE);
            assert_eq!(NetRplGetInfo(h, 0, &mut buf), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn rpl_database_crud_flags_limits_filtering_cloning_and_paging() {
        reset_state();
        unsafe {
            let mut h: RplHandle = null_mut();
            assert_eq!(NetRplOpen(null(), &mut h), NERR_SUCCESS);
            let mut parm: DWORD = 0xFFFF;

            // 1. Vendors: Add requires level 1 only; 0-based ErrorParameter
            let mut v1 = to_wide_z("0020af");
            let mut v1c = to_wide_z("3Com EtherLink");
            let mut v2 = to_wide_z("008048");
            let mut long_str = to_wide_z(&"x".repeat(RPL_MAX_STRING_LENGTH + 1));

            let vi0 = RplVendorInfo0 {
                vendor_name: wptr(&mut v1),
                vendor_comment: wptr(&mut v1c),
            };
            assert_eq!(
                NetRplVendorAdd(h, 0, (&vi0 as *const RplVendorInfo0).cast(), &mut parm),
                ERROR_INVALID_LEVEL
            );

            let mut vi1 = RplVendorInfo1 {
                vendor_name: wptr(&mut v1),
                vendor_comment: wptr(&mut long_str),
                flags: 0,
            };
            assert_eq!(
                NetRplVendorAdd(h, 1, (&vi1 as *const RplVendorInfo1).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, VENDOR_PARM_COMMENT);

            vi1.vendor_comment = wptr(&mut v1c);
            vi1.flags = 1;
            assert_eq!(
                NetRplVendorAdd(h, 1, (&vi1 as *const RplVendorInfo1).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, VENDOR_PARM_FLAGS);

            vi1.flags = 0;
            assert_eq!(
                NetRplVendorAdd(h, 1, (&vi1 as *const RplVendorInfo1).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplVendorAdd(h, 1, (&vi1 as *const RplVendorInfo1).cast(), null_mut()),
                NERR_RPL_VENDOR_NAME_UNAVAILABLE
            );

            // Second vendor with NULL comment
            let vi1_null_comm = RplVendorInfo1 {
                vendor_name: wptr(&mut v2),
                vendor_comment: null_mut(),
                flags: 0,
            };
            assert_eq!(
                NetRplVendorAdd(
                    h,
                    1,
                    (&vi1_null_comm as *const RplVendorInfo1).cast(),
                    null_mut()
                ),
                NERR_SUCCESS
            );

            // Vendor enum paging: small PrefMaxLength returns at least 1 row + ERROR_MORE_DATA
            let mut buf: *mut u8 = null_mut();
            let (mut read_n, mut total_n, mut resume) = (0u32, 0u32, 0u32);
            assert_eq!(
                NetRplVendorEnum(h, 1, &mut buf, 10, &mut read_n, &mut total_n, &mut resume),
                ERROR_MORE_DATA
            );
            assert_eq!(read_n, 1);
            assert_eq!(total_n, 2);
            assert_eq!(resume, 1);
            let vr0 = buf.cast::<RplVendorInfo1>().read_unaligned();
            assert_eq!(read_w(vr0.vendor_name), "0020AF");
            assert_eq!(read_w(vr0.vendor_comment), "3Com EtherLink");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            assert_eq!(
                NetRplVendorEnum(h, 1, &mut buf, 10, &mut read_n, &mut total_n, &mut resume),
                NERR_SUCCESS
            );
            assert_eq!(read_n, 1);
            assert_eq!(total_n, 1);
            assert_eq!(resume, 0);
            let vr1 = buf.cast::<RplVendorInfo1>().read_unaligned();
            assert_eq!(read_w(vr1.vendor_name), "008048");
            assert!(vr1.vendor_comment.is_null());
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 2. Adapters: Add requires level 1 only
            let mut a1 = to_wide_z("0020af112233");
            let mut a1c = to_wide_z("Lab Adapter 1");
            let mut a2 = to_wide_z("008048445566");
            let ai0 = RplAdapterInfo0 {
                adapter_name: wptr(&mut a1),
                adapter_comment: wptr(&mut a1c),
            };
            assert_eq!(
                NetRplAdapterAdd(h, 0, (&ai0 as *const RplAdapterInfo0).cast(), null_mut()),
                ERROR_INVALID_LEVEL
            );
            let ai1 = RplAdapterInfo1 {
                adapter_name: wptr(&mut a1),
                adapter_comment: wptr(&mut a1c),
                flags: 0,
            };
            let ai2 = RplAdapterInfo1 {
                adapter_name: wptr(&mut a2),
                adapter_comment: null_mut(),
                flags: 0,
            };
            assert_eq!(
                NetRplAdapterAdd(h, 1, (&ai1 as *const RplAdapterInfo1).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplAdapterAdd(h, 1, (&ai2 as *const RplAdapterInfo1).cast(), null_mut()),
                NERR_SUCCESS
            );

            // 3. Boot blocks: exact BootName/BootComment/Flags/VendorName order & max BootName=12
            let mut bname = to_wide_z("dos3c");
            let mut too_long_bname = to_wide_z("BOOTNAME12345"); // 13 > 12
            let mut bcomm = to_wide_z("DOS 6.22 3Com");
            let mut bbc = to_wide_z(r"BBLOCK\NETBEUI\ELNK3\DOSBB.CNF");
            let mut bi2 = RplBootInfo2 {
                boot_name: wptr(&mut too_long_bname),
                boot_comment: wptr(&mut bcomm),
                flags: BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE,
                vendor_name: wptr(&mut v1),
                bbc_file: wptr(&mut bbc),
                window_size: 4,
            };
            assert_eq!(
                NetRplBootAdd(h, 2, (&bi2 as *const RplBootInfo2).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, BOOT_PARM_NAME);

            bi2.boot_name = wptr(&mut bname);
            bi2.flags = 0; // must be TRUE (1) or FALSE (2)
            assert_eq!(
                NetRplBootAdd(h, 2, (&bi2 as *const RplBootInfo2).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, BOOT_PARM_FLAGS);

            bi2.flags = BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE;
            assert_eq!(
                NetRplBootAdd(h, 2, (&bi2 as *const RplBootInfo2).cast(), null_mut()),
                NERR_SUCCESS
            );

            // BootEnum level 0 must expose BootName + BootComment (not VendorName)
            assert_eq!(
                NetRplBootEnum(
                    h,
                    0,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_n, 1);
            let got_b0 = buf.cast::<RplBootInfo0>().read_unaligned();
            assert_eq!(read_w(got_b0.boot_name), "DOS3C");
            assert_eq!(read_w(got_b0.boot_comment), "DOS 6.22 3Com");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // BootEnum level 1 exposes BootName, BootComment, Flags, VendorName
            assert_eq!(
                NetRplBootEnum(
                    h,
                    1,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    null_mut()
                ),
                NERR_SUCCESS
            );
            let got_b1 = buf.cast::<RplBootInfo1>().read_unaligned();
            assert_eq!(read_w(got_b1.boot_comment), "DOS 6.22 3Com");
            assert_eq!(got_b1.flags, BOOT_FLAGS_FINAL_ACKNOWLEDGMENT_TRUE);
            assert_eq!(read_w(got_b1.vendor_name), "0020AF");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 4. Re-check a config as the boot image appears and disappears.
            let dir = std::env::temp_dir().join(format!("rpl-config-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(
                r"C:\Windows\rpl\RPLFILES\BINFILES\DOS622",
                &dir,
            );
            let mut cname = to_wide_z("dos622");
            let mut ccomm = to_wide_z("MS-DOS 6.22");
            let mut d1 = to_wide_z("DOS");
            let mut d2 = to_wide_z("DOS622");
            let mut fsh = to_wide_z(r"FITS\DOS622");
            let mut fpr = to_wide_z(r"FITS\DOS622P");
            let ci2 = RplConfigInfo2 {
                config_name: wptr(&mut cname),
                config_comment: wptr(&mut ccomm),
                flags: 0,
                boot_name: wptr(&mut bname),
                dir_name: wptr(&mut d1),
                dir_name2: wptr(&mut d2),
                dir_name3: null_mut(),
                dir_name4: null_mut(),
                fit_shared: wptr(&mut fsh),
                fit_personal: wptr(&mut fpr),
            };
            assert_eq!(
                NetRplConfigAdd(h, 2, (&ci2 as *const RplConfigInfo2).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplBootDel(h, bname.as_ptr(), v1.as_ptr()),
                NERR_RPL_BOOT_IN_USE
            );
            assert_eq!(
                NetRplConfigEnum(
                    h,
                    a1.as_ptr(),
                    1,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_n, 1);
            let got_c1 = buf.cast::<RplConfigInfo1>().read_unaligned();
            assert_eq!(read_w(got_c1.config_name), "DOS622");
            assert_eq!(got_c1.flags, CONFIG_FLAGS_ENABLED_FALSE);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
            let image = dir.join("COMMAND.COM");
            std::fs::write(&image, []).unwrap();
            let mut action = RplInfo0 {
                flags: RPL_CHECK_CONFIGS | 1,
            };
            let params = (&raw const action).cast::<u8>();
            assert_eq!(
                NetRplSetInfo(h, 0, params, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            action.flags = RPL_CHECK_CONFIGS;
            assert_eq!(
                NetRplSetInfo(h, 0, (&raw const action).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplConfigEnum(
                    h,
                    null(),
                    1,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                buf.cast::<RplConfigInfo1>().read_unaligned().flags,
                CONFIG_FLAGS_ENABLED_TRUE
            );
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
            std::fs::remove_file(image).unwrap();
            std::fs::remove_dir(dir).unwrap();
            assert_eq!(
                NetRplSetInfo(h, 0, (&raw const action).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                rpl_state().lock().unwrap().configs[0].flags,
                CONFIG_FLAGS_ENABLED_FALSE
            );

            // 5. Profiles (inherits .FIT extension; ProfileSetInfo rejects ProfileName/ConfigName changes)
            let mut pname = to_wide_z("labdos");
            let mut pcomm = to_wide_z("Lab DOS Profile");
            let pi2 = RplProfileInfo2 {
                profile_name: wptr(&mut pname),
                profile_comment: wptr(&mut pcomm),
                flags: 0,
                config_name: wptr(&mut cname),
                boot_name: null_mut(),
                fit_shared: null_mut(),
                fit_personal: null_mut(),
            };
            assert_eq!(
                NetRplProfileAdd(h, 2, (&pi2 as *const RplProfileInfo2).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplConfigDel(h, cname.as_ptr()),
                NERR_RPL_CONFIG_NOT_EMPTY
            );

            let mut p2name = to_wide_z("labdos2");
            assert_eq!(
                NetRplProfileClone(h, pname.as_ptr(), p2name.as_ptr(), null()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplProfileGetInfo(h, p2name.as_ptr(), 2, &mut buf),
                NERR_SUCCESS
            );
            let got_p = buf.cast::<RplProfileInfo2>().read_unaligned();
            assert_eq!(read_w(got_p.profile_name), "LABDOS2");
            assert!(got_p.profile_comment.is_null());
            assert_eq!(read_w(got_p.boot_name), "DOS3C");
            assert_eq!(read_w(got_p.fit_shared), r"FITS\DOS622.FIT");
            assert_eq!(read_w(got_p.fit_personal), r"FITS\DOS622P.FIT");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // ProfileSetInfo rejects rename and ConfigName change
            let mut other_pname = to_wide_z("RENAMED");
            let bad_rename = RplProfileInfo0 {
                profile_name: wptr(&mut other_pname),
                profile_comment: null_mut(),
            };
            assert_eq!(
                NetRplProfileSetInfo(
                    h,
                    p2name.as_ptr(),
                    0,
                    (&bad_rename as *const RplProfileInfo0).cast(),
                    &mut parm
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, PROFILE_PARM_NAME);

            let mut updated_pcomm = to_wide_z("Updated Comment");
            let pset = RplProfileInfo0 {
                profile_name: null_mut(),
                profile_comment: wptr(&mut updated_pcomm),
            };
            assert_eq!(
                NetRplProfileSetInfo(
                    h,
                    p2name.as_ptr(),
                    0,
                    (&pset as *const RplProfileInfo0).cast(),
                    null_mut()
                ),
                NERR_SUCCESS
            );

            // 6. Workstations: exact WKSTA_FLAGS_* values & per-group merge on SetInfo
            let mut w1name = to_wide_z("wksta01");
            let mut w1comm = to_wide_z("Client 1");
            let incomplete_flags = WKSTA_FLAGS_SHARING_FALSE | WKSTA_FLAGS_LOGON_INPUT_OPTIONAL;
            let valid_flags = WKSTA_FLAGS_LOGON_INPUT_OPTIONAL
                | WKSTA_FLAGS_SHARING_FALSE
                | WKSTA_FLAGS_DHCP_FALSE
                | WKSTA_FLAGS_DELETE_FALSE;

            let mut wi2 = RplWkstaInfo2 {
                wksta_name: wptr(&mut w1name),
                wksta_comment: wptr(&mut w1comm),
                flags: incomplete_flags,
                profile_name: wptr(&mut pname),
                boot_name: null_mut(),
                fit_file: null_mut(),
                adapter_name: wptr(&mut a1),
                tcpip_address: 0x0A00_0001,
                tcpip_subnet: 0xFFFF_FF00,
                tcpip_gateway: 0x0A00_00FE,
            };
            assert_eq!(
                NetRplWkstaAdd(h, 2, (&wi2 as *const RplWkstaInfo2).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, WKSTA_PARM_FLAGS);

            wi2.flags = valid_flags;
            wi2.adapter_name = wptr(&mut a2); // incompatible vendor 008048
            assert_eq!(
                NetRplWkstaAdd(h, 2, (&wi2 as *const RplWkstaInfo2).cast(), null_mut()),
                NERR_RPL_INCOMPATIBLE_PROFILE
            );
            wi2.adapter_name = wptr(&mut a1);
            assert_eq!(
                NetRplWkstaAdd(h, 2, (&wi2 as *const RplWkstaInfo2).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplProfileDel(h, pname.as_ptr()),
                NERR_RPL_PROFILE_NOT_EMPTY
            );

            // Adapter table is NOT auto-deleted by WkstaAdd (both adapters remain)
            assert_eq!(
                NetRplAdapterEnum(
                    h,
                    0,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_n, 2);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Clone wksta
            let w2name = to_wide_z("wksta02");
            let w2comm = to_wide_z("Client 2");
            let a3 = to_wide_z("0020AF778899");
            assert_eq!(
                NetRplWkstaClone(
                    h,
                    w1name.as_ptr(),
                    w2name.as_ptr(),
                    w2comm.as_ptr(),
                    a3.as_ptr(),
                    0x0A00_0002
                ),
                NERR_SUCCESS
            );

            // SetInfo merges individual flag groups and updates FitFile on Sharing change
            let wset = RplWkstaInfo1 {
                wksta_name: null_mut(),
                wksta_comment: null_mut(),
                flags: WKSTA_FLAGS_SHARING_TRUE,
                profile_name: wptr(&mut p2name),
            };
            assert_eq!(
                NetRplWkstaSetInfo(
                    h,
                    w2name.as_ptr(),
                    1,
                    (&wset as *const RplWkstaInfo1).cast(),
                    null_mut()
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetRplWkstaGetInfo(h, w2name.as_ptr(), 2, &mut buf),
                NERR_SUCCESS
            );
            let got_w = buf.cast::<RplWkstaInfo2>().read_unaligned();
            assert_eq!(
                got_w.flags,
                WKSTA_FLAGS_LOGON_INPUT_OPTIONAL
                    | WKSTA_FLAGS_SHARING_TRUE
                    | WKSTA_FLAGS_DHCP_FALSE
                    | WKSTA_FLAGS_DELETE_FALSE
            );
            assert_eq!(read_w(got_w.fit_file), r"FITS\DOS622.FIT");
            assert_eq!(read_w(got_w.profile_name), "LABDOS2");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Tear down in dependency order
            assert_eq!(NetRplWkstaDel(h, w1name.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplWkstaDel(h, w2name.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplProfileDel(h, pname.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplProfileDel(h, p2name.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplConfigDel(h, cname.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplBootDel(h, bname.as_ptr(), v1.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplVendorDel(h, v1.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplVendorDel(h, v2.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplAdapterDel(h, a1.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetRplAdapterDel(h, a1.as_ptr()), NERR_RPL_ADAPTER_NOT_FOUND);
            assert_eq!(NetRplAdapterDel(h, null()), NERR_SUCCESS);
            assert_eq!(NetRplClose(h), NERR_SUCCESS);
        }
    }
}
