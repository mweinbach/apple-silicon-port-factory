//! Read-only guest Active Setup metadata and class specifications.
//! https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/aa359663(v=vs.85)
//! https://learn.microsoft.com/previous-versions/windows/desktop/wmp/detecting-windows-media-player-from-an-application
//! Win64 layout from Wine include/wtypes.idl. CLSID starts at offset 8,
//! after the discriminant and padding for the largest union member.

use super::*;
use std::ptr::null;

const COMPONENTS: &str = r"Software\Microsoft\Active Setup\Installed Components";
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;

pub(super) enum Component {
    Missing,
    Disabled,
    Installed(Option<(u32, u32)>),
}

fn version(text: &str) -> Result<(u32, u32), HRESULT> {
    let mut parts = text.split([',', '.']);
    let mut next = || {
        let part = parts.next().ok_or(E_FAIL)?.trim();
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(E_FAIL);
        }
        part.parse::<u16>().map(u32::from).map_err(|_| E_FAIL)
    };
    let ms = (next()? << 16) | next()?;
    let ls = (next()? << 16) | next()?;
    if parts.next().is_some() {
        return Err(E_FAIL);
    }
    Ok((ms, ls))
}

pub(super) fn component(id: Guid) -> Result<Component, HRESULT> {
    let key = format!(r"{COMPONENTS}\{id:?}");
    match zones::dword(zones::HKLM, &key, "IsInstalled")? {
        None => Ok(Component::Missing),
        Some(0) => Ok(Component::Disabled),
        Some(1) => {
            let raw = zones::registry_text(zones::HKLM, &key, "Version")?;
            Ok(Component::Installed(
                raw.as_deref().map(version).transpose()?,
            ))
        }
        Some(_) => Err(E_FAIL),
    }
}

pub(super) fn component_id(id: Guid) -> Result<Option<String>, HRESULT> {
    let key = format!(r"{COMPONENTS}\{id:?}");
    let raw = zones::registry_text(zones::HKLM, &key, "ComponentID")?;
    Ok(raw.filter(|s| !s.is_empty()))
}

pub(super) fn unit_guid(text: &str) -> Option<Guid> {
    if !text.starts_with('{') || !text.ends_with('}') || text.len() != 38 {
        return None;
    }
    crate::misc::ole32::parse_guid_str(text).map(Guid::from_bytes)
}

pub(super) unsafe fn spec_class(spec: *const c_void) -> Result<Option<Guid>, HRESULT> {
    let kind = read_unaligned(spec.cast::<u32>());
    let union = spec.cast::<u8>().add(8);
    if matches!(kind, 0 | 6) {
        return Ok(Some(read_unaligned(union.cast::<Guid>())));
    }
    let name = read_unaligned(union.cast::<LPCWSTR>());
    let value = unit_key(name).ok_or(E_INVALIDARG)?;
    match kind {
        1 => {
            if !value.starts_with('.') || value.len() > 255 || value.contains(['\\', '/']) {
                return Err(E_INVALIDARG);
            }
            let Some(progid) = zones::registry_text(HKCR, &value, "")? else {
                return Ok(None);
            };
            class_from_progid(&progid)
        }
        2 | 4 => {
            let (file, mime) = if kind == 2 {
                (null(), name)
            } else {
                (name, null())
            };
            let mut class = CLSID_NULL;
            let result = GetClassFileOrMime(null_mut(), file, null(), 0, mime, 0, &mut class);
            if result == S_OK {
                Ok(Some(class))
            } else if result == E_INVALIDARG {
                Err(E_INVALIDARG)
            } else {
                Ok(None)
            }
        }
        3 => class_from_progid(&value),
        5 => Ok(unit_guid(&value)),
        _ => Err(E_INVALIDARG),
    }
}

fn class_from_progid(name: &str) -> Result<Option<Guid>, HRESULT> {
    if name.is_empty() || name.len() > 255 || name.contains(['\\', '/']) {
        return Err(E_INVALIDARG);
    }
    let Some(class) = zones::registry_text(HKCR, &format!(r"{name}\CLSID"), "")? else {
        return Ok(None);
    };
    unit_guid(&class).map(Some).ok_or(E_FAIL)
}

pub(super) unsafe fn query_version(query: *const c_void) -> (u32, u32) {
    if query.is_null() {
        return (0, 0);
    }
    let words = query.cast::<u32>();
    (words.add(6).read_unaligned(), words.add(7).read_unaligned())
}

pub(super) unsafe fn feature(spec: *const c_void, query: *mut c_void, flags: u32) -> HRESULT {
    // The runtime cannot invoke the IE Just-in-Time installer. Requests
    // that force it are denied even if another version is already present.
    if flags & 5 != 0 {
        return E_ACCESSDENIED;
    }
    let record = match spec_class(spec) {
        Ok(Some(id)) => component(id),
        Ok(None) => return S_FALSE,
        Err(error) => return error,
    };
    match record {
        Ok(Component::Missing) => S_FALSE,
        Ok(Component::Disabled) => E_ACCESSDENIED,
        Ok(Component::Installed(found)) => {
            let requested = query_version(query);
            if flags & 2 != 0 && !query.is_null() {
                let Some((hi, lo)) = found else {
                    return E_FAIL;
                };
                let words = query.cast::<u32>();
                words.add(6).write_unaligned(hi);
                words.add(7).write_unaligned(lo);
            }
            if requested != (0, 0) && found.is_none_or(|v| v < requested) {
                return E_ACCESSDENIED;
            }
            S_OK
        }
        Err(error) => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_setup_peek_returns_installed_version_without_installing_or_upgrading() {
        let id = guid("85afcf1e-794a-4e69-b1a2-3e912434817d");
        let registry = format!(r"{COMPONENTS}\{id:?}");
        assert!(matches!(component(id), Ok(Component::Missing)));
        let key = strings::to_wide_z(&registry);
        let root = zones::HKLM;
        let field = strings::to_wide_z("IsInstalled");
        let text_field = strings::to_wide_z("Version");
        let ver = strings::to_wide_z("12,34,56,78");
        let mut bytes = [0x7fu8; 42];
        let mut query = [0u8; 34];
        unsafe {
            let spec = bytes.as_mut_ptr().add(1);
            let ctx = query.as_mut_ptr().add(1).cast::<c_void>();
            spec.cast::<u32>().write_unaligned(0);
            spec.add(8).cast::<Guid>().write_unaligned(id);
            assert_eq!(FaultInIEFeature(null_mut(), spec.cast(), ctx, 2), S_FALSE);
            let one = 1u32;
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    root,
                    key.as_ptr(),
                    field.as_ptr(),
                    4,
                    std::ptr::addr_of!(one).cast(),
                    4
                ),
                0
            );
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    root,
                    key.as_ptr(),
                    text_field.as_ptr(),
                    1,
                    ver.as_ptr().cast(),
                    (ver.len() * 2) as u32
                ),
                0
            );
            assert_eq!(FaultInIEFeature(null_mut(), spec.cast(), ctx, 2), S_OK);
            assert_eq!(query_version(ctx), (0x000c0022, 0x0038004e));
            let unit = strings::to_wide_z(&format!("{id:?}"));
            let mut result = [0u8; 74];
            let info = result.as_mut_ptr().add(1).cast::<SOFTDISTINFO>();
            info.cast::<u32>().write_unaligned(72);
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), info), S_OK);
            let installed = info.read_unaligned();
            assert_eq!(
                (installed.installed_ms, installed.installed_ls),
                (0x000c0022, 0x0038004e)
            );
            assert_eq!((installed.advertised_ms, installed.advertised_ls), (0, 0));
            assert_eq!(&query[..25], &[0u8; 25]);
            assert_eq!((query[33], bytes[0], bytes[41]), (0, 0x7f, 0x7f));
            ctx.cast::<u32>().add(6).write_unaligned(u32::MAX);
            assert_eq!(
                FaultInIEFeature(null_mut(), spec.cast(), ctx, 0),
                E_ACCESSDENIED
            );
            assert_eq!(
                FaultInIEFeature(null_mut(), spec.cast(), ctx, 4),
                E_ACCESSDENIED
            );
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(root, key.as_ptr(), field.as_ptr()),
                0
            );
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(root, key.as_ptr(), text_field.as_ptr()),
                0
            );
            assert_eq!(crate::advapi32::RegDeleteKeyW(root, key.as_ptr()), 0);
        }
        assert!(version("1,2,-3,4").is_err());
        assert!(version("1.2.3.65536").is_err());
        assert!(version("1,2,3").is_err());
    }
}
