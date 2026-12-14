//! SHELL32's association registration object, adapted from Wine 12.0-rc2
//! dlls/shell32/assoc.c, Copyright 2002 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Microsoft documents QueryCurrentDefault as the remaining supported
//! IApplicationAssociationRegistration method on Windows 8 and later.
//! Implement all four association types against the guest registry and
//! keep the Vista-only slots callable without modifying any defaults.

use super::*;

pub(super) const CLSID: Guid = guid("591209c7-767b-42b2-9fba-44ee4615f2c7");
const IID: Guid = guid("4e530b0a-e611-4c77-a3ac-9031d022281b");

const MACHINE: u32 = 0;
const EFFECTIVE: u32 = 1;
const USER: u32 = 2;
const EXTENSION: u32 = 0;
const PROTOCOL: u32 = 1;
const CLIENT: u32 = 2;
const MIME: u32 = 3;

struct Registration;
type Object = *mut ComObj<Registration>;

fn validate(name: &str, ty: u32, level: u32) -> Result<(), HRESULT> {
    if !matches!(level, MACHINE | EFFECTIVE | USER) {
        return Err(E_INVALIDARG);
    }
    match ty {
        EXTENSION if !name.starts_with('.') || !valid_component(name) => Err(E_INVALIDARG),
        PROTOCOL => {
            if !valid_component(name) || name.contains(':') {
                return Err(E_INVALIDARG);
            }
            scheme(&format!("{name}:")).map(|_| ())
        }
        CLIENT | MIME if name.is_empty() => Err(NO_ASSOCIATION),
        CLIENT if !valid_component(name) => Err(E_INVALIDARG),
        MIME if !name
            .split_once('/')
            .is_some_and(|(a, b)| valid_component(a) && valid_component(b)) =>
        {
            Err(E_INVALIDARG)
        }
        EXTENSION | CLIENT | MIME => Ok(()),
        _ => Err(E_INVALIDARG),
    }
}

// A machine protocol denotes the legacy command string. Machine MIME
// registrations instead identify a CLSID. Neither is a ProgID to resolve
// a second time. AL_USER may not fall back to either form.
fn class_default(root: HANDLE, name: &str, ty: u32) -> Option<String> {
    if ty == CLIENT {
        return registry_default(root, &format!(r"Software\Clients\{name}"));
    }
    let mut key = match ty {
        EXTENSION => name.to_owned(),
        PROTOCOL => format!(r"{name}\shell\open\command"),
        MIME => format!(r"MIME\Database\Content Type\{name}"),
        _ => return None,
    };
    if root != HKCR {
        key = format!(r"Software\Classes\{key}");
    }
    registry_string(root, &key, (ty == MIME).then_some("CLSID"))
}

fn resolve(name: &str, ty: u32, level: u32) -> Result<String, HRESULT> {
    validate(name, ty, level)?;
    if level != MACHINE {
        if let Some(value) = user_choice(name, ty)
            .or_else(|| class_default(HKCU, name, ty))
            .filter(|s| !s.is_empty())
        {
            return Ok(value);
        }
        if level == USER {
            return Err(NO_ASSOCIATION);
        }
    }
    class_default(HKLM, name, ty)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if ty == CLIENT {
                return None;
            }
            class_default(HKCR, name, ty).filter(|s| !s.is_empty())
        })
        .ok_or(NO_ASSOCIATION)
}

pub(in crate::misc) fn effective_protocol(name: &str) -> Result<String, HRESULT> {
    resolve(name, PROTOCOL, EFFECTIVE)
}

unsafe extern "win64" fn query_interface(
    this: Object,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID])
}

unsafe extern "win64" fn query_default(
    _this: Object,
    query: LPCWSTR,
    ty: u32,
    level: u32,
    out: *mut LPWSTR,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let Ok(Some(name)) = input(query.cast(), true) else {
        return E_INVALIDARG;
    };
    match resolve(&name, ty, level) {
        Ok(value) => crate::misc::shcore::SHStrDupW(to_wide_z(&value).as_ptr(), out),
        Err(hr) => hr,
    }
}

fn legacy_method(name: &str) -> HRESULT {
    log::warn!("IApplicationAssociationRegistration::{name} is unsupported since Windows 8");
    E_NOTIMPL
}

unsafe fn legacy_boolean(out: *mut BOOL, method: &str) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    out.write_unaligned(FALSE);
    legacy_method(method)
}

unsafe extern "win64" fn is_default(
    _this: Object,
    _query: LPCWSTR,
    _ty: u32,
    _level: u32,
    _app: LPCWSTR,
    out: *mut BOOL,
) -> HRESULT {
    legacy_boolean(out, "QueryAppIsDefault")
}

unsafe extern "win64" fn all_defaults(
    _this: Object,
    _level: u32,
    _app: LPCWSTR,
    out: *mut BOOL,
) -> HRESULT {
    legacy_boolean(out, "QueryAppIsDefaultAll")
}

unsafe extern "win64" fn set_default(
    _this: Object,
    _app: LPCWSTR,
    _query: LPCWSTR,
    _ty: u32,
) -> HRESULT {
    legacy_method("SetAppAsDefault")
}

unsafe extern "win64" fn set_all(_this: Object, _app: LPCWSTR) -> HRESULT {
    legacy_method("SetAppAsDefaultAll")
}

unsafe extern "win64" fn clear(_this: Object) -> HRESULT {
    legacy_method("ClearUserAssociations")
}

pub(super) unsafe fn create(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    if *iid != IID && *iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    static TABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            query_interface as *const () as usize,
            com_add_ref::<Registration> as *const () as usize,
            com_release::<Registration> as *const () as usize,
            query_default as *const () as usize,
            is_default as *const () as usize,
            all_defaults as *const () as usize,
            set_default as *const () as usize,
            set_all as *const () as usize,
            clear as *const () as usize,
        ]
    });
    register_host_vtable(IID, vt.as_ptr(), vt.len());
    out.write_unaligned(ComObj::new(vt.as_ptr(), Registration).cast());
    S_OK
}

pub unsafe extern "win64" fn SHCreateAssociationRegistration(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    create(&iid.read_unaligned(), out)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{put, Keys};
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn layered_defaults_return_independent_task_allocations_and_no_legacy_mutation() {
        unsafe {
            let mut keys = Keys::default();
            let ext = ".shell-registration-test";
            let machine = keys.create(HKCR, ext);
            put(&machine, "", "Port.Machine");
            let mut obj = null_mut();
            assert_eq!(
                crate::lookup("shell32.dll", "SHCreateAssociationRegistration"),
                Some(SHCreateAssociationRegistration as *const ())
            );
            assert_eq!(
                crate::lookup("windows.storage.dll", "SHCreateAssociationRegistration"),
                Some(SHCreateAssociationRegistration as *const ())
            );
            assert_eq!(
                crate::lookup("shlwapi.dll", "SHCreateAssociationRegistration"),
                None
            );
            assert_eq!(
                SHCreateAssociationRegistration(&Guid::ZERO, &mut obj),
                E_NOINTERFACE
            );
            assert!(obj.is_null());
            assert_eq!(SHCreateAssociationRegistration(&IID, null_mut()), E_POINTER);
            assert_eq!(
                SHCreateAssociationRegistration(&IID_IUnknown, &mut obj),
                S_OK
            );
            let mut other = null_mut();
            assert_eq!(com_call_qi(obj, &IID, &mut other), S_OK);
            assert_eq!(other, obj);
            assert_eq!(com_call_release(other), 1);
            let call = |slot, args: &[u64]| com_call_slot_raw(obj, slot, args).unwrap() as HRESULT;
            let mut storage = [0xa5u8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<LPWSTR>();
            let name = to_wide_z(ext);
            let query = |level| {
                call(
                    3,
                    &[
                        name.as_ptr() as u64,
                        EXTENSION as u64,
                        level as u64,
                        out as u64,
                    ],
                )
            };
            assert_eq!(query(USER), NO_ASSOCIATION);
            assert!(out.read_unaligned().is_null());
            assert_eq!(query(EFFECTIVE), S_OK);
            let first = out.read_unaligned();
            assert_eq!(crate::strings::from_wide(first), "Port.Machine");
            let root =
                format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}");
            keys.create(HKCU, &root);
            let choice = keys.create(HKCU, &format!(r"{root}\UserChoice"));
            put(&choice, "ProgId", "Port.User");
            for (level, result) in [
                (MACHINE, "Port.Machine"),
                (EFFECTIVE, "Port.User"),
                (USER, "Port.User"),
            ] {
                assert_eq!(query(level), S_OK);
                let ptr = out.read_unaligned();
                assert_ne!(first, ptr);
                assert_eq!(crate::strings::from_wide(ptr), result);
                CoTaskMemFree(ptr.cast());
            }
            assert_eq!(crate::strings::from_wide(first), "Port.Machine");
            CoTaskMemFree(first.cast());
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            let mut yes = TRUE;
            let ptr = std::ptr::addr_of_mut!(yes) as u64;
            assert_eq!(call(4, &[name.as_ptr() as u64, 0, 1, 0, ptr]), E_NOTIMPL);
            assert_eq!(yes, FALSE);
            assert_eq!(call(5, &[1, 0, ptr]), E_NOTIMPL);
            for slot in [6, 7, 8] {
                assert_eq!(call(slot, &[]), E_NOTIMPL);
            }
            assert_eq!(query(USER), S_OK);
            assert_eq!(crate::strings::from_wide(out.read_unaligned()), "Port.User");
            CoTaskMemFree(out.read_unaligned().cast());
            assert_eq!(query(7), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(call(3, &[name.as_ptr() as u64, 0, 1, 0]), E_INVALIDARG);
            assert_eq!(com_call_release(obj), 0);
        }
    }

    #[test]
    fn protocol_mime_and_start_menu_defaults_keep_their_own_syntax() {
        unsafe {
            let mut keys = Keys::default();
            let command = r#""Q:\Virtual Browser.exe" "%1""#;
            keys.create(HKCR, "port-protocol");
            let key = keys.create(HKCR, r"port-protocol\shell\open\command");
            put(&key, "", command);
            assert_eq!(
                resolve("port-protocol", PROTOCOL, MACHINE).as_deref(),
                Ok(command)
            );
            assert_eq!(
                resolve("port-protocol", PROTOCOL, USER),
                Err(NO_ASSOCIATION)
            );
            let key = keys.create(HKCU, r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\port-protocol\UserChoice");
            put(&key, "ProgId", "Port.Browser");
            assert_eq!(
                resolve("port-protocol", PROTOCOL, EFFECTIVE).as_deref(),
                Ok("Port.Browser")
            );
            let clsid = "{591209C7-767B-42B2-9FBA-44EE4615F2C7}";
            let key = keys.create(
                HKLM,
                r"Software\Classes\MIME\Database\Content Type\application/x-port-association",
            );
            put(&key, "CLSID", clsid);
            assert_eq!(
                resolve("application/x-port-association", MIME, EFFECTIVE).as_deref(),
                Ok(clsid)
            );
            let key = keys.create(HKCU, r"Software\Clients\PortTestMail");
            put(&key, "", "Port.Mail");
            assert_eq!(
                resolve("PortTestMail", CLIENT, USER).as_deref(),
                Ok("Port.Mail")
            );
            for (ty, name, code) in [
                (EXTENSION, "", E_INVALIDARG),
                (EXTENSION, "missing-dot", E_INVALIDARG),
                (PROTOCOL, "", E_INVALIDARG),
                (PROTOCOL, "p://", E_INVALIDARG),
                (CLIENT, "", NO_ASSOCIATION),
                (MIME, "", NO_ASSOCIATION),
                (MIME, "application/x/test", E_INVALIDARG),
                (5, "unknown", E_INVALIDARG),
            ] {
                assert_eq!(resolve(name, ty, EFFECTIVE), Err(code));
            }
        }
    }
}
