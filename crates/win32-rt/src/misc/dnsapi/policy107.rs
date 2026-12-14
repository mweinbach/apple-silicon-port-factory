//! Historical Windows 2000 (`5.0.2195`) `dnsapi.dll` registration-policy
//! exports replacing 8 Wine 12 stubs in `db/wine12_exports.tsv`:
//! `DnsEnableDynamicRegistration`, `DnsDisableDynamicRegistration`,
//! `DnsIsDynamicRegistrationEnabled`,
//! `DnsEnableAdapterDomainNameRegistration`,
//! `DnsDisableAdapterDomainNameRegistration`,
//! `DnsIsAdapterDomainNameRegistrationEnabled`,
//! `DnsGetMaxNumberOfAddressesToRegister`, and
//! `DnsSetMaxNumberOfAddressesToRegister`.
//!
//! # Static historical ABI evidence (Microsoft Update Catalog + MSDL)
//! Verified read-only via `llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and CodeView MSF 2.0 PDB public symbol parsing against two independent
//! official Microsoft Windows 2000 SP4 `dnsapi.dll` builds and their matching
//! MSDL `.dbg`/`.pdb` symbols (all 8 function bodies are instruction-for-
//! instruction identical across both builds; Windows XP `5.1+` removed these
//! exports and exposed the underlying registry policies via `DnsQueryConfig`):
//! - Windows 2000 SP4 `5.0.2195.7280` (KB951748 v2, official Microsoft Update
//!   Catalog `windows2000-kb951748-v2-x86-enu`):
//!   - `dnsapi.dll`: `Machine=0x014c`, `TimeDateStamp=0x49EC2B84`,
//!     `SizeOfImage=0x25000`, `ImageBase=0x77980000`, MSDL key `49EC2B8425000`,
//!     SHA-256 `80ac63f7d2af2ee4203389add6fc4ef3785ee627a31353afc7db9666d4976070`
//!   - Matching MSDL `dnsapi.dbg` (`49EC2B8425000`, SHA-256
//!     `c2ce4b5a5a3998d0fb04fc8b157e61215bb7456f7701d894e1a3dc314d94462a`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=32`, MSDL key `3F63523020`,
//!     SHA-256 `85d74241bcee84f6657830286d60328c55594b42b4bfe1925f06b4e14a17b61d`)
//! - Windows 2000 SP4 `5.0.2195.7151` (KB945553, official Microsoft Update
//!   Catalog `windows2000-kb945553-x86-enu`, package SHA-256
//!   `a67ecdcac7f83aa06e5a04ecf4de3bdb829e0aa4dd748d9a15d91829820349cc`):
//!   - `dnsapi.dll`: `Machine=0x014c`, `TimeDateStamp=0x47B59279`,
//!     `SizeOfImage=0x24000`, `ImageBase=0x77980000`, MSDL key `47B5927924000`,
//!     SHA-256 `28095bb316d897dda74e8ca10ca9a807b5ad40368bbde048c127c79f3d10c34c`
//!   - Matching MSDL `dnsapi.dbg` (`47B5927924000`, SHA-256
//!     `fcbb4efdba28ee3b333948391f9973334c0021120eef0e980bf8adb8b1b3bc21`) ->
//!     NB10 `dnsapi.pdb` (`Sig=0x3F635230`, `Age=22`, MSDL key `3F63523016`,
//!     SHA-256 `a016a7bd204d2a833ee74101f38557573c4d3efadd2a81c69209c9b4f8736142`)
//! - Windows XP SP3 `5.1.2600.6089` (`dnsapi.dll` MSDL key `4D6F3AFD27000`,
//!   `DnsQueryConfig` / `DnsQueryConfigDword` table at `0x76f41e78`):
//!   confirms `DnsQueryConfig` consumes these three policies under
//!   `DnsConfigPrimaryHostNameRegistrationEnabled` (`9`),
//!   `DnsConfigAdapterHostNameRegistrationEnabled` (`10`), and
//!   `DnsConfigAddressRegistrationMaxCount` (`11`).
//!
//! ## Verified exports and contracts (KB951748 v2 / KB945553 RVAs)
//! - `DnsEnableDynamicRegistration` (`#41`, `0x0cec7` / `0x0ce97`,
//!   `_DnsEnableDynamicRegistration@4`):
//!   `VOID WINAPI DnsEnableDynamicRegistration(LPCWSTR pAdapterName)`.
//!   Creates/opens guest `HKLM\System\CurrentControlSet\Services\Tcpip\Parameters`
//!   (when `pAdapterName == NULL`) or `...\Parameters\Interfaces\<pAdapterName>`
//!   with `KEY_WRITE` (`0x20006`) and class `L"Class"`, and writes
//!   `REG_DWORD` `DisableDynamicUpdate = 0`.
//! - `DnsDisableDynamicRegistration` (`#36`, `0x0cf90` / `0x0cf60`,
//!   `_DnsDisableDynamicRegistration@4`):
//!   `VOID WINAPI DnsDisableDynamicRegistration(LPCWSTR pAdapterName)`.
//!   Same target key selection; writes `REG_DWORD` `DisableDynamicUpdate = 1`.
//! - `DnsIsDynamicRegistrationEnabled` (`#67`, `0x0d05d` / `0x0d02d`,
//!   `_DnsIsDynamicRegistrationEnabled@4`):
//!   `BOOL WINAPI DnsIsDynamicRegistrationEnabled(LPCWSTR pAdapterName)`.
//!   Opens the same global/per-adapter key with `KEY_READ` (`0x20019`) and reads
//!   `REG_DWORD` `DisableDynamicUpdate`. Returns `TRUE` (`1`) when the key or
//!   value is absent or `0`, and `FALSE` (`0`) when non-zero (or on an invalid
//!   non-null guest pointer).
//! - `DnsEnableAdapterDomainNameRegistration` (`#39`, `0x0d122` / `0x0d0f2`,
//!   `_DnsEnableAdapterDomainNameRegistration@4`):
//!   `VOID WINAPI DnsEnableAdapterDomainNameRegistration(LPCWSTR pAdapterName)`.
//!   No-op when `pAdapterName == NULL`; otherwise creates/opens
//!   `...\Parameters\Interfaces\<pAdapterName>` with `KEY_WRITE` and class
//!   `L"Class"` and writes `REG_DWORD` `EnableAdapterDomainNameRegistration = 1`.
//! - `DnsDisableAdapterDomainNameRegistration` (`#34`, `0x0d1d7` / `0x0d1a7`,
//!   `_DnsDisableAdapterDomainNameRegistration@4`):
//!   `VOID WINAPI DnsDisableAdapterDomainNameRegistration(LPCWSTR pAdapterName)`.
//!   No-op when `pAdapterName == NULL`; otherwise writes `REG_DWORD`
//!   `EnableAdapterDomainNameRegistration = 0`.
//! - `DnsIsAdapterDomainNameRegistrationEnabled` (`#66`, `0x0d288` / `0x0d258`,
//!   `_DnsIsAdapterDomainNameRegistrationEnabled@4`):
//!   `BOOL WINAPI DnsIsAdapterDomainNameRegistrationEnabled(LPCWSTR pAdapterName)`.
//!   Returns `FALSE` (`0`) when `pAdapterName == NULL` or when the adapter key
//!   or `EnableAdapterDomainNameRegistration` value is absent; otherwise returns
//!   `TRUE` (`1`) iff the `REG_DWORD` value is non-zero.
//! - `DnsGetMaxNumberOfAddressesToRegister` (`#58`, `0x0d337` / `0x0d307`,
//!   `_DnsGetMaxNumberOfAddressesToRegister@4`):
//!   `DWORD WINAPI DnsGetMaxNumberOfAddressesToRegister(LPCWSTR pAdapterName)`.
//!   Returns `0` when `pAdapterName == NULL` or when
//!   `...\Parameters\Interfaces\<pAdapterName>` cannot be opened; returns `1`
//!   when the adapter key exists but `MaxNumberOfAddressesToRegister` is absent
//!   or unreadable; otherwise returns the stored `REG_DWORD` value (including
//!   explicit `0`).
//! - `DnsSetMaxNumberOfAddressesToRegister` (`#115`, `0x0d3ea` / `0x0d3ba`,
//!   `_DnsSetMaxNumberOfAddressesToRegister@8`):
//!   `BOOL WINAPI DnsSetMaxNumberOfAddressesToRegister(LPCWSTR pAdapterName, DWORD dwMaxNumberOfAddressesToRegister)`.
//!   Returns `FALSE` (`0`) when `pAdapterName == NULL`; otherwise creates/opens
//!   `...\Parameters\Interfaces\<pAdapterName>` with `KEY_READ | KEY_WRITE`
//!   (`0x2001F`) and class `L"DnsAPIClass"`, writes `REG_DWORD`
//!   `MaxNumberOfAddressesToRegister`, and returns `TRUE` (`1`) on success.
//!
//! ## Real `dnsapi.dll` consumers
//! - `dns98::DnsGetNetworkInformation()` reads
//!   `Interfaces\<adapter>\EnableAdapterDomainNameRegistration` (setting
//!   `DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME = 0x10`) and
//!   `Interfaces\<adapter>\DisableDynamicUpdate` (controlling
//!   `DNS_ADAPTER_FLAG_DYNAMIC_UPDATE = 0x20`).
//! - `dnsapi::DnsQueryConfig()` consumes all three guest-registry policies via
//!   `query_config_dword` for `DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED`
//!   (`9`), `DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED` (`10`), and
//!   `DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT` (`11`).
//!
//! Strictly guest-local registry state: zero host mutations, zero wire traffic.

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_SUCCESS};
use crate::types::{BOOL, DWORD, FALSE, HANDLE, LONG, LPCWSTR, LPVOID, TRUE};
use std::ptr::{null_mut, read_unaligned, write_unaligned};

pub(super) const DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED: u32 = 9;
pub(super) const DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED: u32 = 10;
pub(super) const DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT: u32 = 11;

const HKEY_LOCAL_MACHINE_VAL: usize = 0x8000_0002;
const KEY_READ_ACCESS: u32 = 0x0002_0019;
const KEY_WRITE_ACCESS: u32 = 0x0002_0006;
const KEY_READ_WRITE_ACCESS: u32 = 0x0002_001F;
const REG_DWORD_TYPE: u32 = 4;

// Bounded adapter-name length including NUL terminator (covers `MAX_ADAPTER_NAME_LENGTH` = 256).
const MAX_ADAPTER_NAME_UNITS: usize = 257;

const TCPIP_PARAMS_KEY: &str = r"System\CurrentControlSet\Services\Tcpip\Parameters";
const TCPIP_INTERFACES_PREFIX: &str =
    r"System\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\";

const VAL_DISABLE_DYNAMIC_UPDATE: &str = "DisableDynamicUpdate";
const VAL_REGISTRATION_ENABLED: &str = "RegistrationEnabled";
const VAL_ENABLE_ADAPTER_DOMAIN_REG: &str = "EnableAdapterDomainNameRegistration";
const VAL_REGISTER_ADAPTER_NAME: &str = "RegisterAdapterName";
const VAL_MAX_ADDRS_TO_REGISTER: &str = "MaxNumberOfAddressesToRegister";
const VAL_REGISTRATION_MAX_ADDR_COUNT: &str = "RegistrationMaxAddressCount";

const CLASS_DEFAULT: &str = "Class";
const CLASS_DNS_API: &str = "DnsAPIClass";

enum AdapterArg {
    Null,
    Valid(String),
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegDwordRead {
    KeyMissing,
    ValueMissingOrInvalid,
    Value(u32),
}

/// Validates and reads an optional guest `LPCWSTR` adapter name safely at any
/// alignment, rejecting unmapped/inaccessible memory, unterminated or overlong
/// strings, empty names, and registry path-traversal separators (`\`, `/`, `.`, `..`).
fn parse_adapter_arg(p_adapter_name: LPCWSTR) -> AdapterArg {
    if p_adapter_name.is_null() {
        return AdapterArg::Null;
    }
    let Ok(name) = read_terminated_text(p_adapter_name as usize, true, MAX_ADAPTER_NAME_UNITS)
    else {
        return AdapterArg::Invalid;
    };
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('\\')
        || name.contains('/')
        || name.contains('\0')
    {
        return AdapterArg::Invalid;
    }
    AdapterArg::Valid(name)
}

fn interface_subkey(adapter_name: &str) -> String {
    let mut s = String::with_capacity(TCPIP_INTERFACES_PREFIX.len() + adapter_name.len());
    s.push_str(TCPIP_INTERFACES_PREFIX);
    s.push_str(adapter_name);
    s
}

unsafe fn read_reg_dword_state(subkey: &str, value_name: &str) -> RegDwordRead {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        KEY_READ_ACCESS,
        &mut hkey,
    ) != ERROR_SUCCESS
        || hkey.is_null()
    {
        return RegDwordRead::KeyMissing;
    }

    let val_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut raw = [0u8; 4];
    let mut cb: u32 = 4;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    RegCloseKey(hkey);

    if rc == ERROR_SUCCESS && ty == REG_DWORD_TYPE && cb == 4 {
        RegDwordRead::Value(u32::from_le_bytes(raw))
    } else {
        RegDwordRead::ValueMissingOrInvalid
    }
}

unsafe fn write_reg_dword(
    subkey: &str,
    value_name: &str,
    class_name: &str,
    sam: u32,
    value: u32,
) -> bool {
    let sub_w = to_wide_z(subkey);
    let mut class_w = to_wide_z(class_name);
    let mut hkey: HANDLE = null_mut();
    let mut disp: u32 = 0;
    if RegCreateKeyExW(
        HKEY_LOCAL_MACHINE_VAL as HANDLE,
        sub_w.as_ptr(),
        0,
        class_w.as_mut_ptr(),
        0,
        sam,
        null_mut(),
        &mut hkey,
        &mut disp,
    ) != ERROR_SUCCESS
        || hkey.is_null()
    {
        return false;
    }

    let val_w = to_wide_z(value_name);
    let bytes = value.to_le_bytes();
    let set_rc = RegSetValueExW(
        hkey,
        val_w.as_ptr(),
        0,
        REG_DWORD_TYPE,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    RegCloseKey(hkey);
    set_rc == ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// 1. Dynamic registration policy (global when pAdapterName == NULL, else per-adapter)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsEnableDynamicRegistration(p_adapter_name: LPCWSTR) {
    let saved = last_error();
    let subkey = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => TCPIP_PARAMS_KEY.to_string(),
        AdapterArg::Valid(name) => interface_subkey(&name),
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return;
        }
    };
    let _ = write_reg_dword(
        &subkey,
        VAL_DISABLE_DYNAMIC_UPDATE,
        CLASS_DEFAULT,
        KEY_WRITE_ACCESS,
        0,
    );
    set_last_error(saved);
}

pub unsafe extern "win64" fn DnsDisableDynamicRegistration(p_adapter_name: LPCWSTR) {
    let saved = last_error();
    let subkey = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => TCPIP_PARAMS_KEY.to_string(),
        AdapterArg::Valid(name) => interface_subkey(&name),
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return;
        }
    };
    let _ = write_reg_dword(
        &subkey,
        VAL_DISABLE_DYNAMIC_UPDATE,
        CLASS_DEFAULT,
        KEY_WRITE_ACCESS,
        1,
    );
    set_last_error(saved);
}

pub unsafe extern "win64" fn DnsIsDynamicRegistrationEnabled(p_adapter_name: LPCWSTR) -> BOOL {
    let saved = last_error();
    let subkey = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => TCPIP_PARAMS_KEY.to_string(),
        AdapterArg::Valid(name) => interface_subkey(&name),
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    let enabled = match read_reg_dword_state(&subkey, VAL_DISABLE_DYNAMIC_UPDATE) {
        RegDwordRead::KeyMissing | RegDwordRead::ValueMissingOrInvalid => TRUE,
        RegDwordRead::Value(v) => {
            if v == 0 {
                TRUE
            } else {
                FALSE
            }
        }
    };
    set_last_error(saved);
    enabled
}

// ---------------------------------------------------------------------------
// 2. Adapter domain name registration policy (per-adapter only; NULL is no-op / FALSE)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsEnableAdapterDomainNameRegistration(p_adapter_name: LPCWSTR) {
    let saved = last_error();
    let name = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => {
            set_last_error(saved);
            return;
        }
        AdapterArg::Valid(name) => name,
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return;
        }
    };
    let subkey = interface_subkey(&name);
    let _ = write_reg_dword(
        &subkey,
        VAL_ENABLE_ADAPTER_DOMAIN_REG,
        CLASS_DEFAULT,
        KEY_WRITE_ACCESS,
        1,
    );
    set_last_error(saved);
}

pub unsafe extern "win64" fn DnsDisableAdapterDomainNameRegistration(p_adapter_name: LPCWSTR) {
    let saved = last_error();
    let name = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => {
            set_last_error(saved);
            return;
        }
        AdapterArg::Valid(name) => name,
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return;
        }
    };
    let subkey = interface_subkey(&name);
    let _ = write_reg_dword(
        &subkey,
        VAL_ENABLE_ADAPTER_DOMAIN_REG,
        CLASS_DEFAULT,
        KEY_WRITE_ACCESS,
        0,
    );
    set_last_error(saved);
}

pub unsafe extern "win64" fn DnsIsAdapterDomainNameRegistrationEnabled(
    p_adapter_name: LPCWSTR,
) -> BOOL {
    let saved = last_error();
    let name = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => {
            set_last_error(saved);
            return FALSE;
        }
        AdapterArg::Valid(name) => name,
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    let subkey = interface_subkey(&name);
    let enabled = match read_reg_dword_state(&subkey, VAL_ENABLE_ADAPTER_DOMAIN_REG) {
        RegDwordRead::Value(v) if v != 0 => TRUE,
        _ => FALSE,
    };
    set_last_error(saved);
    enabled
}

// ---------------------------------------------------------------------------
// 3. MaxNumberOfAddressesToRegister (per-adapter only; NULL -> 0 / FALSE)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DnsGetMaxNumberOfAddressesToRegister(
    p_adapter_name: LPCWSTR,
) -> DWORD {
    let saved = last_error();
    let name = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => {
            set_last_error(saved);
            return 0;
        }
        AdapterArg::Valid(name) => name,
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    let subkey = interface_subkey(&name);
    // Matches Win2000 KB951748 v2 (`0x7798d3b1..0x7798d3e4`) and KB945553:
    // key missing -> 0; key exists but value absent/unreadable -> 1; else stored DWORD.
    let count = match read_reg_dword_state(&subkey, VAL_MAX_ADDRS_TO_REGISTER) {
        RegDwordRead::KeyMissing => 0,
        RegDwordRead::ValueMissingOrInvalid => 1,
        RegDwordRead::Value(v) => v,
    };
    set_last_error(saved);
    count
}

pub unsafe extern "win64" fn DnsSetMaxNumberOfAddressesToRegister(
    p_adapter_name: LPCWSTR,
    max_addresses: DWORD,
) -> BOOL {
    let saved = last_error();
    let name = match parse_adapter_arg(p_adapter_name) {
        AdapterArg::Null => {
            set_last_error(saved);
            return FALSE;
        }
        AdapterArg::Valid(name) => name,
        AdapterArg::Invalid => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    let subkey = interface_subkey(&name);
    let ok = write_reg_dword(
        &subkey,
        VAL_MAX_ADDRS_TO_REGISTER,
        CLASS_DNS_API,
        KEY_READ_WRITE_ACCESS,
        max_addresses,
    );
    set_last_error(saved);
    if ok {
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// 4. DnsQueryConfig DWORD policy consumer (DNS_CONFIG_TYPE 9, 10, 11)
// ---------------------------------------------------------------------------

unsafe fn read_dyn_reg_enabled_at(subkey: &str) -> Option<DWORD> {
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_DISABLE_DYNAMIC_UPDATE) {
        return Some(if v == 0 { 1 } else { 0 });
    }
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_REGISTRATION_ENABLED) {
        return Some(if v != 0 { 1 } else { 0 });
    }
    None
}

unsafe fn read_adapter_domain_reg_at(subkey: &str) -> Option<DWORD> {
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_ENABLE_ADAPTER_DOMAIN_REG) {
        return Some(if v != 0 { 1 } else { 0 });
    }
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_REGISTER_ADAPTER_NAME) {
        return Some(if v != 0 { 1 } else { 0 });
    }
    None
}

unsafe fn read_max_addresses_at(subkey: &str) -> Option<DWORD> {
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_MAX_ADDRS_TO_REGISTER) {
        return Some(v);
    }
    if let RegDwordRead::Value(v) = read_reg_dword_state(subkey, VAL_REGISTRATION_MAX_ADDR_COUNT) {
        return Some(v);
    }
    None
}

/// Evaluates `DnsQueryConfig` for `DnsConfigPrimaryHostNameRegistrationEnabled` (`9`),
/// `DnsConfigAdapterHostNameRegistrationEnabled` (`10`), and
/// `DnsConfigAddressRegistrationMaxCount` (`11`) from guest-local `HKLM` registry
/// state, using checked unaligned guest reads and writes.
pub(super) unsafe fn query_config_dword(
    config: u32,
    adapter: LPCWSTR,
    buffer: LPVOID,
    len: *mut DWORD,
) -> LONG {
    if len.is_null() || inaccessible(len as usize, std::mem::size_of::<DWORD>(), true).is_some() {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    let adapter_subkey = match parse_adapter_arg(adapter) {
        AdapterArg::Null => None,
        AdapterArg::Valid(name) => Some(interface_subkey(&name)),
        AdapterArg::Invalid => return ERROR_INVALID_PARAMETER as LONG,
    };

    let saved = last_error();
    let value: DWORD = match config {
        DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED => adapter_subkey
            .as_deref()
            .and_then(|k| read_dyn_reg_enabled_at(k))
            .or_else(|| read_dyn_reg_enabled_at(TCPIP_PARAMS_KEY))
            .unwrap_or(1),
        DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED => adapter_subkey
            .as_deref()
            .and_then(|k| read_adapter_domain_reg_at(k))
            .or_else(|| read_adapter_domain_reg_at(TCPIP_PARAMS_KEY))
            .unwrap_or(0),
        DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT => adapter_subkey
            .as_deref()
            .and_then(|k| read_max_addresses_at(k))
            .or_else(|| read_max_addresses_at(TCPIP_PARAMS_KEY))
            .unwrap_or(1),
        _ => {
            set_last_error(saved);
            return ERROR_INVALID_PARAMETER as LONG;
        }
    };
    set_last_error(saved);

    let needed = std::mem::size_of::<DWORD>() as DWORD;
    if !buffer.is_null() && (buffer as usize).abs_diff(len as usize) < needed as usize {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let avail = read_unaligned(len);
    write_unaligned(len, needed);
    if buffer.is_null() {
        return ERROR_SUCCESS as LONG;
    }
    if avail < needed {
        return ERROR_MORE_DATA as LONG;
    }
    if inaccessible(buffer as usize, std::mem::size_of::<DWORD>(), true).is_some() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    write_unaligned(buffer.cast::<DWORD>(), value);
    ERROR_SUCCESS as LONG
}

#[cfg(test)]
mod tests {
    use super::super::{DnsFreeNetworkInformation, DnsGetNetworkInformation};
    use super::*;
    use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::iphlpapi::GetAdaptersInfo;
    use std::ffi::c_void;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const REG_SZ_TYPE: u32 = 1;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;

    const IP_ADAPTER_INFO_SIZE: usize = 704;
    const IP_ADAPTER_INFO_NAME_OFFSET: usize = 0x00C;
    const DNS_NETWORK_INFO_HEADER_SIZE: usize = 0x10;
    const DNS_ADAPTER_INFO_FLAGS_OFFSET: usize = 0x20;
    const DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME: DWORD = 0x0000_0010;
    const DNS_ADAPTER_FLAG_DYNAMIC_UPDATE: DWORD = 0x0000_0020;

    fn make_unaligned_wide_buf(text: &str) -> Vec<u8> {
        let units = to_wide_z(text);
        let mut raw = Vec::with_capacity(1 + units.len() * 2 + 1);
        raw.push(0xCC);
        for u in units {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        raw.push(0xCC);
        raw
    }

    unsafe fn set_reg_sz(subkey: &str, name: &str, value: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE_VAL as HANDLE,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_WRITE_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let val_w = to_wide_z(name);
        let data_w = to_wide_z(value);
        let bytes: Vec<u8> = data_w.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ_TYPE,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_val(subkey: &str, name: &str) {
        let sub_w = to_wide_z(subkey);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE_VAL as HANDLE,
            sub_w.as_ptr(),
            0,
            KEY_WRITE_ACCESS,
            &mut hkey,
        ) == ERROR_SUCCESS
            && !hkey.is_null()
        {
            let val_w = to_wide_z(name);
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    unsafe fn del_reg_key(subkey: &str) {
        let sub_w = to_wide_z(subkey);
        let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE_VAL as HANDLE, sub_w.as_ptr());
    }

    unsafe fn first_local_adapter_name() -> Option<String> {
        let mut size: u32 = 0;
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..4 {
            let ptr = if buf.is_empty() {
                null_mut()
            } else {
                buf.as_mut_ptr().cast::<c_void>()
            };
            let rc = GetAdaptersInfo(ptr, &mut size);
            if rc == ERROR_SUCCESS {
                if buf.len() < IP_ADAPTER_INFO_SIZE {
                    return None;
                }
                let raw = &buf[IP_ADAPTER_INFO_NAME_OFFSET..IP_ADAPTER_INFO_NAME_OFFSET + 260];
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let name = String::from_utf8_lossy(&raw[..end]).into_owned();
                return if name.is_empty() { None } else { Some(name) };
            }
            if rc == ERROR_BUFFER_OVERFLOW && size > 0 && (size as usize) <= 16 * 1024 * 1024 {
                buf.resize(size as usize, 0);
                continue;
            }
            return None;
        }
        None
    }

    #[test]
    fn dynamic_registration_global_per_adapter_and_negative_guards() {
        unsafe {
            let adapter = "{POLICY107-DYN-ADAPTER}";
            let if_key = interface_subkey(adapter);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_REGISTRATION_ENABLED);
            del_reg_key(&if_key);

            let sentinel = 0x1357_2468u32;

            // Global default (absent) -> TRUE, LastError preserved.
            set_last_error(sentinel);
            assert_eq!(DnsIsDynamicRegistrationEnabled(std::ptr::null()), TRUE);
            assert_eq!(last_error(), sentinel);

            // Global disable -> FALSE + REG_DWORD 1; global enable -> TRUE + REG_DWORD 0.
            set_last_error(sentinel);
            DnsDisableDynamicRegistration(std::ptr::null());
            assert_eq!(last_error(), sentinel);
            assert_eq!(
                read_reg_dword_state(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE),
                RegDwordRead::Value(1)
            );
            assert_eq!(DnsIsDynamicRegistrationEnabled(std::ptr::null()), FALSE);

            set_last_error(sentinel);
            DnsEnableDynamicRegistration(std::ptr::null());
            assert_eq!(last_error(), sentinel);
            assert_eq!(
                read_reg_dword_state(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE),
                RegDwordRead::Value(0)
            );
            assert_eq!(DnsIsDynamicRegistrationEnabled(std::ptr::null()), TRUE);

            // Per-adapter unaligned wide string: missing key -> TRUE.
            let unaligned = make_unaligned_wide_buf(adapter);
            let adapter_ptr = unaligned.as_ptr().add(1).cast::<u16>();
            set_last_error(sentinel);
            assert_eq!(DnsIsDynamicRegistrationEnabled(adapter_ptr), TRUE);
            assert_eq!(last_error(), sentinel);

            // Disable per-adapter -> FALSE; global stays TRUE.
            DnsDisableDynamicRegistration(adapter_ptr);
            assert_eq!(
                read_reg_dword_state(&if_key, VAL_DISABLE_DYNAMIC_UPDATE),
                RegDwordRead::Value(1)
            );
            assert_eq!(DnsIsDynamicRegistrationEnabled(adapter_ptr), FALSE);
            assert_eq!(DnsIsDynamicRegistrationEnabled(std::ptr::null()), TRUE);

            // Enable per-adapter -> TRUE.
            DnsEnableDynamicRegistration(adapter_ptr);
            assert_eq!(
                read_reg_dword_state(&if_key, VAL_DISABLE_DYNAMIC_UPDATE),
                RegDwordRead::Value(0)
            );
            assert_eq!(DnsIsDynamicRegistrationEnabled(adapter_ptr), TRUE);

            // Non-zero DWORD (42) disables; wrong REG_SZ type falls back to TRUE.
            assert!(write_reg_dword(
                &if_key,
                VAL_DISABLE_DYNAMIC_UPDATE,
                CLASS_DEFAULT,
                KEY_WRITE_ACCESS,
                42
            ));
            assert_eq!(DnsIsDynamicRegistrationEnabled(adapter_ptr), FALSE);
            set_reg_sz(&if_key, VAL_DISABLE_DYNAMIC_UPDATE, "not-a-dword");
            assert_eq!(DnsIsDynamicRegistrationEnabled(adapter_ptr), TRUE);

            // Negative checks: bad pointer, PAGE_NOACCESS, empty, traversal, overlong.
            let noaccess = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_NOACCESS);
            assert!(!noaccess.is_null());
            let empty_w = to_wide_z("");
            let trav_w = to_wide_z(r"..\Parameters");
            let slash_w = to_wide_z("a/b");
            let long_str = "A".repeat(MAX_ADAPTER_NAME_UNITS + 4);
            let long_w = to_wide_z(&long_str);

            for bad_ptr in [
                0x1000usize as LPCWSTR,
                noaccess.cast::<u16>(),
                empty_w.as_ptr(),
                trav_w.as_ptr(),
                slash_w.as_ptr(),
                long_w.as_ptr(),
            ] {
                set_last_error(0);
                assert_eq!(DnsIsDynamicRegistrationEnabled(bad_ptr), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                DnsDisableDynamicRegistration(bad_ptr);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                DnsEnableDynamicRegistration(bad_ptr);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_ne!(VirtualFree(noaccess, 0, MEM_RELEASE), 0);

            del_reg_val(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE);
            del_reg_key(&if_key);
        }
    }

    #[test]
    fn adapter_domain_name_registration_and_max_addresses_contracts() {
        unsafe {
            let adapter = "{POLICY107-DOM-MAX-ADAPTER}";
            let if_key = interface_subkey(adapter);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_ENABLE_ADAPTER_DOMAIN_REG);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_MAX_ADDRS_TO_REGISTER);
            del_reg_key(&if_key);

            let sentinel = 0x2468_1357u32;

            // NULL behavior for adapter-only APIs: no-op / FALSE / 0, preserving LastError.
            set_last_error(sentinel);
            DnsEnableAdapterDomainNameRegistration(std::ptr::null());
            DnsDisableAdapterDomainNameRegistration(std::ptr::null());
            assert_eq!(
                DnsIsAdapterDomainNameRegistrationEnabled(std::ptr::null()),
                FALSE
            );
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(std::ptr::null()), 0);
            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(std::ptr::null(), 5),
                FALSE
            );
            assert_eq!(last_error(), sentinel);
            assert!(!matches!(
                read_reg_dword_state(TCPIP_PARAMS_KEY, VAL_ENABLE_ADAPTER_DOMAIN_REG),
                RegDwordRead::Value(_)
            ));

            // Unaligned wide adapter name.
            let unaligned = make_unaligned_wide_buf(adapter);
            let adapter_ptr = unaligned.as_ptr().add(1).cast::<u16>();

            // Missing adapter key -> IsAdapterDomainNameRegistrationEnabled == FALSE,
            // DnsGetMaxNumberOfAddressesToRegister == 0 (distinct from missing value -> 1).
            set_last_error(sentinel);
            assert_eq!(DnsIsAdapterDomainNameRegistrationEnabled(adapter_ptr), FALSE);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 0);
            assert_eq!(last_error(), sentinel);

            // Enable adapter domain registration creates key + writes 1;
            // MaxNumberOfAddressesToRegister is still absent -> returns 1 (Win2000 default).
            set_last_error(sentinel);
            DnsEnableAdapterDomainNameRegistration(adapter_ptr);
            assert_eq!(last_error(), sentinel);
            assert_eq!(
                read_reg_dword_state(&if_key, VAL_ENABLE_ADAPTER_DOMAIN_REG),
                RegDwordRead::Value(1)
            );
            assert_eq!(DnsIsAdapterDomainNameRegistrationEnabled(adapter_ptr), TRUE);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 1);

            // Disable adapter domain registration writes 0 -> FALSE.
            DnsDisableAdapterDomainNameRegistration(adapter_ptr);
            assert_eq!(
                read_reg_dword_state(&if_key, VAL_ENABLE_ADAPTER_DOMAIN_REG),
                RegDwordRead::Value(0)
            );
            assert_eq!(DnsIsAdapterDomainNameRegistrationEnabled(adapter_ptr), FALSE);

            // Wrong type for EnableAdapterDomainNameRegistration -> FALSE.
            set_reg_sz(&if_key, VAL_ENABLE_ADAPTER_DOMAIN_REG, "1");
            assert_eq!(DnsIsAdapterDomainNameRegistrationEnabled(adapter_ptr), FALSE);

            // SetMaxNumberOfAddressesToRegister explicit 0, 5, and large value.
            set_last_error(sentinel);
            assert_eq!(DnsSetMaxNumberOfAddressesToRegister(adapter_ptr, 0), TRUE);
            assert_eq!(last_error(), sentinel);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 0);

            assert_eq!(DnsSetMaxNumberOfAddressesToRegister(adapter_ptr, 5), TRUE);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 5);

            assert_eq!(
                DnsSetMaxNumberOfAddressesToRegister(adapter_ptr, 0x1234_5678),
                TRUE
            );
            assert_eq!(
                DnsGetMaxNumberOfAddressesToRegister(adapter_ptr),
                0x1234_5678
            );

            // Wrong type while key exists -> fallback 1; deleted value while key exists -> 1;
            // deleted key -> 0.
            set_reg_sz(&if_key, VAL_MAX_ADDRS_TO_REGISTER, "five");
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 1);
            del_reg_val(&if_key, VAL_MAX_ADDRS_TO_REGISTER);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 1);
            del_reg_key(&if_key);
            assert_eq!(DnsGetMaxNumberOfAddressesToRegister(adapter_ptr), 0);

            // Negative guards on adapter-only APIs.
            let trav_w = to_wide_z(r"..\Parameters");
            let empty_w = to_wide_z("");
            for bad_ptr in [0x1000usize as LPCWSTR, trav_w.as_ptr(), empty_w.as_ptr()] {
                set_last_error(0);
                assert_eq!(DnsIsAdapterDomainNameRegistrationEnabled(bad_ptr), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                DnsEnableAdapterDomainNameRegistration(bad_ptr);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                DnsDisableAdapterDomainNameRegistration(bad_ptr);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                assert_eq!(DnsGetMaxNumberOfAddressesToRegister(bad_ptr), 0);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

                set_last_error(0);
                assert_eq!(DnsSetMaxNumberOfAddressesToRegister(bad_ptr, 3), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
        }
    }

    #[test]
    fn real_consumers_query_config_and_dns98_network_info_reflect_policy_mutations() {
        unsafe {
            let adapter = "{POLICY107-CONSUMER-ADAPTER}";
            let if_key = interface_subkey(adapter);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_REGISTRATION_ENABLED);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_ENABLE_ADAPTER_DOMAIN_REG);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_REGISTER_ADAPTER_NAME);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_MAX_ADDRS_TO_REGISTER);
            del_reg_val(TCPIP_PARAMS_KEY, VAL_REGISTRATION_MAX_ADDR_COUNT);
            del_reg_key(&if_key);

            let adapter_w = to_wide_z(adapter);

            // Size probe & short buffer handling on unaligned len/buffer.
            let mut raw_len = [0xAAu8; 8];
            let unaligned_len = raw_len.as_mut_ptr().add(1).cast::<DWORD>();
            write_unaligned(unaligned_len, 0);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT,
                    adapter_w.as_ptr(),
                    null_mut(),
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_len), 4);
            assert_eq!((raw_len[0], raw_len[5]), (0xAA, 0xAA));

            let mut raw_val = [0xBBu8; 8];
            let unaligned_val = raw_val.as_mut_ptr().add(1).cast::<c_void>();
            write_unaligned(unaligned_len, 2);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT,
                    adapter_w.as_ptr(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_MORE_DATA as LONG
            );
            assert_eq!(read_unaligned(unaligned_len), 4);

            // Read-only buffer/len must be rejected without touching the page.
            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            write_unaligned(ro_page.cast::<DWORD>(), 0xDEAD_BEEF);
            let mut old_prot: u32 = 0;
            assert_ne!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), 0);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT,
                    std::ptr::null(),
                    unaligned_val,
                    ro_page.cast::<DWORD>(),
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT,
                    std::ptr::null(),
                    ro_page,
                    unaligned_len,
                ),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(read_unaligned(ro_page.cast::<DWORD>()), 0xDEAD_BEEF);
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), 0);

            // Policy mutations flow directly into query_config_dword for types 9, 10, 11.
            DnsDisableDynamicRegistration(std::ptr::null());
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED,
                    std::ptr::null(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_val.cast::<DWORD>()), 0);

            DnsEnableDynamicRegistration(adapter_w.as_ptr());
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_PRIMARY_HOST_NAME_REGISTRATION_ENABLED,
                    adapter_w.as_ptr(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_val.cast::<DWORD>()), 1);

            DnsEnableAdapterDomainNameRegistration(adapter_w.as_ptr());
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED,
                    adapter_w.as_ptr(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_val.cast::<DWORD>()), 1);

            DnsDisableAdapterDomainNameRegistration(adapter_w.as_ptr());
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADAPTER_HOST_NAME_REGISTRATION_ENABLED,
                    adapter_w.as_ptr(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_val.cast::<DWORD>()), 0);

            assert_eq!(DnsSetMaxNumberOfAddressesToRegister(adapter_w.as_ptr(), 7), TRUE);
            write_unaligned(unaligned_len, 4);
            assert_eq!(
                query_config_dword(
                    DNS_CONFIG_ADDRESS_REGISTRATION_MAX_COUNT,
                    adapter_w.as_ptr(),
                    unaligned_val,
                    unaligned_len,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(read_unaligned(unaligned_val.cast::<DWORD>()), 7);

            // Live dns98::DnsGetNetworkInformation consumer test on the first local adapter.
            if let Some(first_name) = first_local_adapter_name() {
                let first_key = interface_subkey(&first_name);
                let first_w = to_wide_z(&first_name);
                del_reg_val(&first_key, "DisableAdapterDomainName");
                set_reg_sz(&first_key, "NameServer", "192.0.2.53");

                DnsEnableAdapterDomainNameRegistration(first_w.as_ptr());
                DnsEnableDynamicRegistration(first_w.as_ptr());
                let net1 = DnsGetNetworkInformation();
                assert!(!net1.is_null());
                let adapter0 = read_unaligned(
                    (net1 as *const u8)
                        .add(DNS_NETWORK_INFO_HEADER_SIZE)
                        .cast::<LPVOID>(),
                );
                assert!(!adapter0.is_null());
                let flags1 = read_unaligned(
                    (adapter0 as *const u8)
                        .add(DNS_ADAPTER_INFO_FLAGS_OFFSET)
                        .cast::<DWORD>(),
                );
                assert_eq!(
                    flags1
                        & (DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME
                            | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE),
                    DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE
                );
                DnsFreeNetworkInformation(net1);

                DnsDisableAdapterDomainNameRegistration(first_w.as_ptr());
                DnsDisableDynamicRegistration(first_w.as_ptr());
                let net2 = DnsGetNetworkInformation();
                assert!(!net2.is_null());
                let adapter0_2 = read_unaligned(
                    (net2 as *const u8)
                        .add(DNS_NETWORK_INFO_HEADER_SIZE)
                        .cast::<LPVOID>(),
                );
                assert!(!adapter0_2.is_null());
                let flags2 = read_unaligned(
                    (adapter0_2 as *const u8)
                        .add(DNS_ADAPTER_INFO_FLAGS_OFFSET)
                        .cast::<DWORD>(),
                );
                assert_eq!(
                    flags2
                        & (DNS_ADAPTER_FLAG_REGISTER_ADAPTER_NAME
                            | DNS_ADAPTER_FLAG_DYNAMIC_UPDATE),
                    0
                );
                DnsFreeNetworkInformation(net2);

                del_reg_val(&first_key, "NameServer");
                del_reg_val(&first_key, VAL_ENABLE_ADAPTER_DOMAIN_REG);
                del_reg_val(&first_key, VAL_DISABLE_DYNAMIC_UPDATE);
            }

            del_reg_val(TCPIP_PARAMS_KEY, VAL_DISABLE_DYNAMIC_UPDATE);
            del_reg_key(&if_key);
        }
    }
}
