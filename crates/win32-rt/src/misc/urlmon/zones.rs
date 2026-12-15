// Read-only adaptation of Wine 12.0-rc2 dlls/urlmon/sec_mgr.c
// (Copyright 2004 Huw D M Davies, 2004 Jacek Caban, 2009 Detlef
// Riekenberg, 2011 Thomas Mullaly for CodeWeavers), urlmon.inf and
// urlmon.rc (Copyright 2005 Jacek Caban). LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{addr_of_mut, null_mut, read_unaligned, write_unaligned};

const IID_IInternetZoneManager: Guid = guid("79eac9ef-baf9-11ce-8c82-00aa004ba90b");
const IID_IInternetZoneManagerEx: Guid = guid("a4c23339-8e06-431e-9bf4-7e711c085648");
const IID_IInternetZoneManagerEx2: Guid = guid("edc17559-dd5d-4846-8eef-8becba5a4abf");

pub(super) const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
pub(super) const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const ZONES: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\Zones";
pub(super) const ZONE_MAP: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings\ZoneMap";

// The guest registry has no installer phase for urlmon.inf. Provide its
// standard descriptive metadata, with guest overrides for the icon and
// level fields. Action policies are looked up separately below.
struct Description {
    name: &'static str,
    text: &'static str,
    icon: &'static str,
    values: [u32; 4], // minimum, recommended, current, flags
}

const STANDARD: [Description; 5] = [
    Description {
        name: "My Computer",
        text: "Your computer",
        icon: "explorer.exe#0100",
        values: [0, 0, 0, 0x21],
    },
    Description {
        name: "Local intranet",
        text: "This zone contains all Web sites that are on your organization's intranet.",
        icon: "shell32.dll#0018",
        values: [0x10000, 0x10500, 0x10500, 0xdb],
    },
    Description {
        name: "Trusted sites",
        text: "This zone contains Web sites that you trust not to damage your computer or data.",
        icon: "inetcpl.cpl#00004480",
        values: [0x10000, 0x10000, 0x10000, 0x47],
    },
    Description {
        name: "Internet",
        text: "This zone contains all Web sites you haven't placed in other zones.",
        icon: "inetcpl.cpl#001313",
        values: [0x11000, 0x11000, 0x11000, 1],
    },
    Description {
        name: "Restricted sites",
        text: "This zone contains Web sites that could potentially damage your computer or data.",
        icon: "inetcpl.cpl#00004481",
        values: [0x12000, 0x12000, 0x12000, 3],
    },
];

struct Key(HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            crate::advapi32::RegCloseKey(self.0);
        }
    }
}

fn open(root: HANDLE, key: &str) -> Result<Option<Key>, HRESULT> {
    let mut handle = null_mut();
    let status = unsafe {
        crate::advapi32::RegOpenKeyExW(
            root,
            strings::to_wide_z(key).as_ptr(),
            0,
            0x20019,
            &mut handle,
        )
    };
    match status {
        0 => Ok(Some(Key(handle))),
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(E_FAIL),
    }
}

pub(super) fn subkeys(root: HANDLE, key: &str) -> Result<Vec<String>, HRESULT> {
    let Some(handle) = open(root, key)? else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    // A registry key component can be at most 255 UTF-16 code units.
    let mut name = [0u16; 256];
    loop {
        let mut count = name.len() as u32;
        let status = unsafe {
            crate::advapi32::RegEnumKeyExW(
                handle.0,
                names.len() as u32,
                name.as_mut_ptr(),
                &mut count,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match status {
            0 if (count as usize) < name.len() => {
                names.push(String::from_utf16_lossy(&name[..count as usize]));
            }
            err::ERROR_NO_MORE_ITEMS => return Ok(names),
            _ => return Err(E_FAIL),
        }
    }
}

// Malformed policy data and absent data must remain distinguishable.
// A bad record must never cause a less restrictive fallback.
pub(super) fn dword(root: HANDLE, key: &str, name: &str) -> Result<Option<u32>, HRESULT> {
    let mut value = 0u32;
    let mut size = 4u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            root,
            strings::to_wide_z(key).as_ptr(),
            strings::to_wide_z(name).as_ptr(),
            0x10,
            null_mut(),
            addr_of_mut!(value).cast(),
            &mut size,
        )
    };
    match status {
        0 if size == 4 => Ok(Some(value)),
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(E_FAIL),
    }
}

fn text(key: &str, name: &str) -> Option<String> {
    [HKCU, HKLM].into_iter().find_map(|root| registry_text(root, key, name).ok().flatten())
}

pub(super) fn registry_text(root: HANDLE, key: &str, name: &str) -> Result<Option<String>, HRESULT> {
    let key = strings::to_wide_z(key);
    let name = strings::to_wide_z(name);
    let mut raw = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&raw) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            root, key.as_ptr(), name.as_ptr(), 2, null_mut(), raw.as_mut_ptr().cast(), &mut bytes,
        )
    };
    match status {
        0 if bytes.is_multiple_of(2) && bytes <= 520 => {
            let data = &raw[..bytes as usize / 2];
            let data = data.strip_suffix(&[0]).unwrap_or(data);
            if data.contains(&0) {
                return Err(E_FAIL);
            }
            String::from_utf16(data).map(Some).map_err(|_| E_FAIL)
        }
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => Ok(None),
        _ => Err(E_FAIL),
    }
}

pub(super) fn low_rights(zone: u32) -> bool {
    let key = format!(r"{ZONES}\{zone}");
    for root in [HKCU, HKLM] {
        if root == HKCU && super::retail::machine_zones_only() {
            continue;
        }
        match dword(root, &key, "2500") {
            Ok(Some(value)) => return value & 0xf == 0,
            Ok(None) => {}
            Err(_) => return false,
        }
    }
    // In an unconfigured guest, retain the protected URL classification
    // for the Internet and Restricted Sites zones only.
    matches!(zone, URLZONE_INTERNET | 4)
}

// GetZoneActionPolicy returns E_FAIL for both absent and malformed values.
// Only the former may fall back to WinINet's local privacy preferences.
pub(in crate::misc) fn cookie_policy_absent(zone: u32) -> bool {
    let key = format!(r"{ZONES}\{zone}");
    (zone as usize) < STANDARD.len()
        && (super::retail::machine_zones_only() || matches!(dword(HKCU, &key, "1A10"), Ok(None)))
        && matches!(dword(HKLM, &key, "1A10"), Ok(None))
}

pub(super) fn action_policy(zone: u32, action: u32, hive: u32) -> Result<u32, HRESULT> {
    // URLACTION_ACTIVEX_OVERRIDE_SCRIPT_SAFETY and URLACTION_SCRIPT_OVERRIDE_SAFETY
    // are always URLPOLICY_DISALLOW, even if a registry override is present.
    if matches!(action, 0x1203 | 0x1401) {
        return Ok(3);
    }
    let roots: &[HANDLE] = match hive {
        0 if super::retail::machine_zones_only() => &[HKLM],
        0 => &[HKCU, HKLM],
        1 => &[HKLM],
        2 => &[HKCU],
        _ => return Err(E_FAIL),
    };
    let key = format!(r"{ZONES}\{zone}");
    let mut known = (zone as usize) < STANDARD.len();
    for &root in roots {
        if let Some(policy) = dword(root, &key, &format!("{action:X}"))? {
            return Ok(policy);
        }
        if !known {
            known = open(root, &key)?.is_some();
        }
    }
    // No implicit permission for absent policies.
    Err(if known { E_FAIL } else { E_INVALIDARG })
}

type Enumerators = Mutex<Vec<Option<Vec<u32>>>>;
type Manager = ComObj<Enumerators>;

unsafe extern "win64" fn query(
    this: *mut Manager,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[
            IID_IInternetZoneManager,
            IID_IInternetZoneManagerEx,
            IID_IInternetZoneManagerEx2,
        ],
    )
}

#[repr(C)]
struct Attributes {
    size: u32,
    display: [u16; 260],
    description: [u16; 200],
    icon: [u16; 260],
    levels: [u32; 4],
}

unsafe fn copy_text<const N: usize>(dst: *mut [u16; N], src: &str) {
    let mut ptr = dst.cast::<u16>();
    for unit in src.encode_utf16().take(N - 1) {
        write_unaligned(ptr, unit);
        ptr = ptr.add(1);
    }
    write_unaligned(ptr, 0);
}

unsafe extern "win64" fn attributes(
    _this: *mut Manager,
    zone: u32,
    out: *mut Attributes,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let size = read_unaligned(out.cast::<u32>());
    if size != 0 && (size as usize) < std::mem::size_of::<Attributes>() {
        return E_INVALIDARG;
    }
    let key = format!(r"{ZONES}\{zone}");
    let (name, description, default_icon, mut levels) =
        if let Some(entry) = STANDARD.get(zone as usize) {
            (
                entry.name.to_owned(),
                entry.text.to_owned(),
                entry.icon,
                entry.values,
            )
        } else {
            if !matches!(open(HKCU, &key), Ok(Some(_))) {
                return E_FAIL;
            }
            (
                text(&key, "DisplayName").unwrap_or_default(),
                text(&key, "Description").unwrap_or_default(),
                "",
                [0; 4],
            )
        };
    let icon = text(&key, "Icon");
    for (dst, field) in
        levels
            .iter_mut()
            .zip(["MinLevel", "RecommendedLevel", "CurrentLevel", "Flags"])
    {
        for root in [HKCU, HKLM] {
            match dword(root, &key, field) {
                Ok(Some(value)) => {
                    *dst = value;
                    break;
                }
                Ok(None) => {}
                Err(hr) => return hr,
            }
        }
    }
    // Keep caller-owned cbSize and bytes following each string intact.
    copy_text(addr_of_mut!((*out).display), &name);
    copy_text(addr_of_mut!((*out).description), &description);
    copy_text(
        addr_of_mut!((*out).icon),
        icon.as_deref().unwrap_or(default_icon),
    );
    write_unaligned(addr_of_mut!((*out).levels), levels);
    S_OK
}

unsafe extern "win64" fn attributes_ex(
    this: *mut Manager,
    zone: u32,
    out: *mut Attributes,
    _flags: u32,
) -> HRESULT {
    attributes(this, zone, out)
}

unsafe extern "win64" fn policy(
    _this: *mut Manager,
    zone: u32,
    action: u32,
    out: *mut u8,
    len: u32,
    hive: u32,
) -> HRESULT {
    if out.is_null() || len < 4 {
        return E_INVALIDARG;
    }
    match action_policy(zone, action, hive) {
        Ok(value) => {
            write_unaligned(out.cast::<u32>(), value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn policy_ex(
    this: *mut Manager,
    zone: u32,
    action: u32,
    out: *mut u8,
    len: u32,
    hive: u32,
    _flags: u32,
) -> HRESULT {
    policy(this, zone, action, out, len, hive)
}

unsafe extern "win64" fn enumerate(
    this: *mut Manager,
    id: *mut u32,
    count: *mut u32,
    flags: u32,
) -> HRESULT {
    if id.is_null() || count.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let mut zones: Vec<u32> = (0..STANDARD.len() as u32).collect();
    match subkeys(HKCU, ZONES) {
        Ok(keys) => zones.extend(keys.iter().filter_map(|key| key.parse::<u32>().ok())),
        Err(hr) => return hr,
    }
    zones.sort_unstable();
    zones.dedup();
    let len = zones.len() as u32;
    let mut active = Manager::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let index = active
        .iter()
        .position(Option::is_none)
        .unwrap_or(active.len());
    if index == active.len() {
        active.push(Some(zones));
    } else {
        active[index] = Some(zones);
    }
    write_unaligned(id, index as u32);
    write_unaligned(count, len);
    S_OK
}

unsafe extern "win64" fn at(this: *mut Manager, id: u32, index: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let active = Manager::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(value) = active
        .get(id as usize)
        .and_then(Option::as_ref)
        .and_then(|zones| zones.get(index as usize))
    else {
        return E_INVALIDARG;
    };
    write_unaligned(out, *value);
    S_OK
}

unsafe extern "win64" fn destroy(this: *mut Manager, id: u32) -> HRESULT {
    let mut active = Manager::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if active.get_mut(id as usize).and_then(Option::take).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

// No policy writes, administrative fixes, logging UI or synthesized IE
// security state. Keep each unsupported method's actual Win64 signature.
fn unavailable(method: &str) -> HRESULT {
    log::warn!("IInternetZoneManager::{method} is unavailable for read-only offline zones");
    E_NOTIMPL
}

unsafe extern "win64" fn set_attributes(
    _this: *mut Manager,
    _zone: u32,
    _attrs: *const Attributes,
) -> HRESULT {
    unavailable("SetZoneAttributes")
}
unsafe extern "win64" fn custom(
    _this: *mut Manager,
    _zone: u32,
    _id: *const Guid,
    bytes: *mut *mut u8,
    len: *mut u32,
    _hive: u32,
) -> HRESULT {
    write_null_out(bytes);
    if !len.is_null() {
        write_unaligned(len, 0);
    }
    unavailable("GetZoneCustomPolicy")
}
unsafe extern "win64" fn set_custom(
    _this: *mut Manager,
    _zone: u32,
    _id: *const Guid,
    _bytes: *const u8,
    _len: u32,
    _hive: u32,
) -> HRESULT {
    unavailable("SetZoneCustomPolicy")
}
unsafe extern "win64" fn set_policy(
    _this: *mut Manager,
    _zone: u32,
    _action: u32,
    _policy: *const u8,
    _len: u32,
    _hive: u32,
) -> HRESULT {
    unavailable("SetZoneActionPolicy")
}
unsafe extern "win64" fn prompt(
    _this: *mut Manager,
    _action: u32,
    _window: HWND,
    _url: LPCWSTR,
    _text: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    unavailable("PromptAction")
}
unsafe extern "win64" fn log(
    _this: *mut Manager,
    _action: u32,
    _url: LPCWSTR,
    _text: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    unavailable("LogAction")
}
unsafe extern "win64" fn copy_template(
    _this: *mut Manager,
    _template: u32,
    _zone: u32,
    _reserved: u32,
) -> HRESULT {
    unavailable("CopyTemplatePoliciesToZone")
}
unsafe extern "win64" fn set_policy_ex(
    _this: *mut Manager,
    _zone: u32,
    _action: u32,
    _policy: *const u8,
    _len: u32,
    _hive: u32,
    _flags: u32,
) -> HRESULT {
    unavailable("SetZoneActionPolicyEx")
}
unsafe extern "win64" fn security_state(
    _this: *mut Manager,
    _index: u32,
    _respect: BOOL,
    _state: *mut u32,
    _encountered: *mut BOOL,
) -> HRESULT {
    unavailable("GetZoneSecurityState")
}
unsafe extern "win64" fn browser_state(
    _this: *mut Manager,
    _respect: BOOL,
    _state: *mut u32,
    _encountered: *mut BOOL,
    _no_cache: BOOL,
) -> HRESULT {
    unavailable("GetIESecurityState")
}
unsafe extern "win64" fn fix_settings(_this: *mut Manager) -> HRESULT {
    unavailable("FixInsecureSettings")
}

pub unsafe extern "win64" fn CoInternetCreateZoneManager(
    _provider: *mut c_void,
    out: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    static VTABLE: OnceLock<[usize; 21]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Enumerators> as *const () as usize,
            com_release::<Enumerators> as *const () as usize,
            attributes as *const () as usize,
            set_attributes as *const () as usize,
            custom as *const () as usize,
            set_custom as *const () as usize,
            policy as *const () as usize,
            set_policy as *const () as usize,
            prompt as *const () as usize,
            log as *const () as usize,
            enumerate as *const () as usize,
            at as *const () as usize,
            destroy as *const () as usize,
            copy_template as *const () as usize,
            policy_ex as *const () as usize,
            set_policy_ex as *const () as usize,
            attributes_ex as *const () as usize,
            security_state as *const () as usize,
            browser_state as *const () as usize,
            fix_settings as *const () as usize,
        ]
    });
    write_unaligned(out, Manager::new(table, Mutex::new(Vec::new())).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::binding::invoke;
    use super::*;

    #[test]
    fn zone_snapshots_are_independent_and_destroyed_handles_are_invalid() {
        unsafe {
            assert_eq!(
                CoInternetCreateZoneManager(null_mut(), null_mut(), 0),
                E_INVALIDARG
            );
            let mut ptr = null_mut();
            assert_eq!(CoInternetCreateZoneManager(null_mut(), &mut ptr, 0), S_OK);
            let manager = OwnedComPtr(ptr);
            let mut raw = [0xabu8; 14];
            let first = raw.as_mut_ptr().add(1).cast::<u32>();
            let count = first.add(1);
            let zone = first.add(2);
            assert_eq!(
                invoke(manager.0, 11, &[first as u64, count as u64, 1]),
                E_INVALIDARG
            );
            assert_eq!(raw, [0xab; 14]);
            assert_eq!(
                invoke(manager.0, 11, &[first as u64, count as u64, 0]),
                S_OK
            );
            let id = read_unaligned(first);
            let n = read_unaligned(count);
            assert!(n >= 5);
            assert_eq!(id, 0);
            assert_eq!(
                invoke(manager.0, 11, &[first as u64, count as u64, 0]),
                S_OK
            );
            assert_eq!(read_unaligned(first), 1);
            for index in 0..5 {
                assert_eq!(
                    invoke(manager.0, 12, &[id as u64, index, zone as u64]),
                    S_OK
                );
                assert_eq!(read_unaligned(zone), index as u32);
            }
            assert_eq!(
                invoke(manager.0, 12, &[id as u64, n as u64, zone as u64]),
                E_INVALIDARG
            );
            assert_eq!(invoke(manager.0, 13, &[id as u64]), S_OK);
            assert_eq!(invoke(manager.0, 13, &[id as u64]), E_INVALIDARG);
            assert_eq!(
                invoke(manager.0, 12, &[id as u64, 0, zone as u64]),
                E_INVALIDARG
            );
            assert_eq!(invoke(manager.0, 12, &[1, 2, zone as u64]), S_OK);
            assert_eq!(read_unaligned(zone), 2);
            assert_eq!(invoke(manager.0, 13, &[1]), S_OK);
            assert_eq!((raw[0], raw[13]), (0xab, 0xab));
        }
    }

    #[test]
    fn zone_attributes_ex_and_explicit_denials_respect_unaligned_output() {
        unsafe {
            assert_eq!(std::mem::size_of::<Attributes>(), 1460);
            let mut ptr = null_mut();
            assert_eq!(CoInternetCreateZoneManager(null_mut(), &mut ptr, 0), S_OK);
            let manager = OwnedComPtr(ptr);
            let ex = OwnedComPtr::query(manager.0, &IID_IInternetZoneManagerEx2).unwrap();
            assert_eq!(ex.0, manager.0);
            drop(manager);
            let mut bytes = [0x55u8; 1462];
            let dst = bytes.as_mut_ptr().add(1);
            write_unaligned(dst.cast::<u32>(), 1460);
            assert_eq!(invoke(ex.0, 17, &[3, dst as u64, 0]), S_OK);
            assert_eq!(strings::from_wide(dst.add(4).cast()), "Internet");
            assert_eq!(read_unaligned(dst.cast::<u32>()), 1460);
            assert_eq!(
                read_unaligned(dst.add(1444).cast::<[u32; 4]>()),
                [0x11000, 0x11000, 0x11000, 1]
            );
            assert_eq!((bytes[0], bytes[1461]), (0x55, 0x55));
            for action in [0x1203, 0x1401] {
                assert_eq!(invoke(ex.0, 15, &[3, action, dst as u64, 4, 0, 0]), S_OK);
                assert_eq!(read_unaligned(dst.cast::<u32>()), 3);
            }
            write_unaligned(dst.cast::<u32>(), 0xdeadbeef);
            assert_eq!(
                invoke(ex.0, 7, &[3, 0x1203, dst as u64, 3, 0]),
                E_INVALIDARG
            );
            assert_eq!(invoke(ex.0, 7, &[3, 0x1fff, dst as u64, 4, 0]), E_FAIL);
            assert_eq!(invoke(ex.0, 7, &[3, 0x1fff, dst as u64, 4, 99]), E_FAIL);
            assert_eq!(read_unaligned(dst.cast::<u32>()), 0xdeadbeef);
            assert_eq!(invoke(ex.0, 3, &[3, 0]), E_INVALIDARG);
        }
    }

    #[test]
    fn readonly_zone_manager_never_claims_changes_or_a_healthy_security_state() {
        unsafe {
            let mut raw = null_mut();
            assert_eq!(CoInternetCreateZoneManager(null_mut(), &mut raw, 0), S_OK);
            let manager = OwnedComPtr(raw);
            for slot in [4, 6, 8, 9, 10, 14, 16, 20] {
                assert_eq!(invoke(manager.0, slot, &[]), E_NOTIMPL, "slot {slot}");
            }
            let mut value = [0x99u8; 16];
            let bytes = value.as_mut_ptr().add(1).cast::<*mut u8>();
            let size = value.as_mut_ptr().add(10).cast::<u32>();
            assert_eq!(
                invoke(manager.0, 5, &[3, 0, bytes as u64, size as u64, 0]),
                E_NOTIMPL
            );
            assert!(bytes.read_unaligned().is_null());
            assert_eq!(size.read_unaligned(), 0);
            value.fill(0x99);
            assert_eq!(
                invoke(manager.0, 18, &[3, 1, bytes as u64, size as u64]),
                E_NOTIMPL
            );
            assert_eq!(
                invoke(manager.0, 19, &[1, bytes as u64, size as u64, 0]),
                E_NOTIMPL
            );
            assert_eq!(value, [0x99; 16]);
        }
    }
}
