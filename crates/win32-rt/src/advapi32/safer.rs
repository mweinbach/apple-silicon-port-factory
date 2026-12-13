//! Software restriction levels for the guest's standalone policy store.
//! This evaluates guest policy metadata, never launches or validates a file.
//! ABI and constants from Wine 12.0-rc2 include/winsafer.h, winnt.h and
//! Microsoft SaferCreateLevel, SaferGetPolicyInformation, SaferIdentifyLevel,
//! SaferComputeTokenFromLevel, SaferSetLevelInformation, SaferiIsExecutableFileType.

use super::{
    build_sid, current_thread_impersonation_token, guest_io as io, new_process_token_handle,
    registry, registry_dword, registry_multi_string, token_state::State, trustee, TokenObj,
};
use crate::handles::{self, KObject};
use crate::types::{err::*, BOOL, FALSE, HANDLE, LPCWSTR, LPVOID, TRUE};
use std::sync::{Arc, Mutex};

const POLICY: &str = r"Software\Policies\Microsoft\Windows\Safer\CodeIdentifiers";
const DISALLOWED: u32 = 0;
const UNTRUSTED: u32 = 0x1000;
const CONSTRAINED: u32 = 0x10000;
const NORMAL: u32 = 0x20000;
const FULL: u32 = 0x40000;
const LEVELS: [u32; 5] = [DISALLOWED, UNTRUSTED, CONSTRAINED, NORMAL, FULL];

struct Level {
    scope: u32,
    id: u32,
    name: String,
    description: String,
}
struct Object(Mutex<Level>);
impl KObject for Object {
    fn type_name(&self) -> &'static str {
        "SaferLevel"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn scope(machine: u32) -> Result<bool, u32> {
    match machine {
        1 => Ok(true),
        2 => Ok(false),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

fn default_level(machine: bool) -> Result<u32, u32> {
    let id = registry_dword(machine, POLICY, "DefaultLevel")?.unwrap_or(FULL);
    if LEVELS.contains(&id) {
        Ok(id)
    } else {
        Err(ERROR_INVALID_DATA)
    }
}

pub unsafe extern "win64" fn SaferGetPolicyInformation(
    scope_id: u32,
    class: u32,
    size: u32,
    buffer: LPVOID,
    bytes: *mut u32,
    reserved: LPVOID,
) -> BOOL {
    io::boolean((|| {
        if !reserved.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let machine = scope(scope_id)?;
        let data = match class {
            1 => LEVELS.to_vec(),
            2 => vec![registry_dword(machine, POLICY, "TransparentEnabled")?.unwrap_or(0)],
            3 => vec![default_level(machine)?],
            4 => vec![registry_dword(machine, POLICY, "EvaluateUserScope")?.unwrap_or(0)],
            5 => vec![registry_dword(machine, POLICY, "PolicyScope")?.unwrap_or(0)],
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        let data: Vec<_> = data.into_iter().flat_map(u32::to_le_bytes).collect();
        if !buffer.is_null()
            && size as usize >= data.len()
            && !trustee::valid_outputs(&[(buffer as usize, data.len()), (bytes as usize, 4)])
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        io::write(bytes.cast(), &(data.len() as u32).to_le_bytes())?;
        if buffer.is_null() || (size as usize) < data.len() {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        io::write(buffer.cast(), &data)
    })())
}

unsafe fn issue(scope_id: u32, id: u32, out: *mut HANDLE) -> Result<(), u32> {
    scope(scope_id)?;
    if !LEVELS.contains(&id) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::output(out)?;
    let handle = handles::insert(Arc::new(Object(Mutex::new(Level {
        scope: scope_id,
        id,
        name: String::new(),
        description: String::new(),
    }))));
    if let Err(e) = io::write(out.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return Err(e);
    }
    Ok(())
}

pub unsafe extern "win64" fn SaferCreateLevel(
    scope_id: u32,
    id: u32,
    flags: u32,
    out: *mut HANDLE,
    reserved: LPVOID,
) -> BOOL {
    if flags != 1 || !reserved.is_null() {
        return super::err(ERROR_INVALID_PARAMETER, FALSE);
    }
    io::boolean(issue(scope_id, id, out))
}
pub unsafe extern "win64" fn SaferCloseLevel(level: HANDLE) -> BOOL {
    if handles::get_as::<Object>(level).is_none() || !handles::close(level) {
        return super::err(ERROR_INVALID_HANDLE, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn SaferSetLevelInformation(
    level: HANDLE,
    class: u32,
    buffer: LPVOID,
    size: u32,
) -> BOOL {
    io::boolean((|| {
        let object = handles::get_as::<Object>(level).ok_or(ERROR_INVALID_HANDLE)?;
        let mut entry = object.0.lock().unwrap();
        if !matches!(class, 1..=4) || buffer.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if entry.scope == 1 {
            return Err(ERROR_ACCESS_DENIED);
        }
        match class {
            1 | 2 => {
                if size != 4 {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let value = u32::from_le_bytes(io::read(buffer.cast())?);
                if class == 1 {
                    if !LEVELS.contains(&value) {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    if value > entry.id {
                        return Err(ERROR_ACCESS_DENIED);
                    }
                    entry.id = value;
                } else if value != entry.scope {
                    scope(value)?;
                    return Err(ERROR_ACCESS_DENIED);
                }
            }
            _ => {
                if size < 2 || size > 65536 || size & 1 != 0 {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let text = io::name(buffer.cast(), true, (size / 2) as usize)?;
                let target = if class == 3 {
                    &mut entry.name
                } else {
                    &mut entry.description
                };
                *target = text;
            }
        }
        Ok(())
    })())
}

fn filter(state: &mut State, id: u32) -> Result<(bool, u32), u32> {
    if !matches!(id, NORMAL | UNTRUSTED | CONSTRAINED) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let prior = state.clone();
    state.limit_to_user();
    // No less restrictive level can remove an earlier profile.
    let applied = id.min(state.software_level.unwrap_or(FULL));
    state.software_level = Some(applied);
    if applied <= CONSTRAINED {
        // A constrained identity needs a separate grant for Restricted Code.
        // For Untrusted, only open groups can additionally grant access.
        let mut allowed = vec![build_sid(5, &[12])];
        if applied == UNTRUSTED {
            allowed.extend([build_sid(1, &[0]), build_sid(5, &[32, 545])]);
            state.user_attrs = 16; // SE_GROUP_USE_FOR_DENY_ONLY
            for (sid, attrs) in &mut state.groups {
                if !allowed.contains(sid) && *attrs & super::SE_GROUP_INTEGRITY == 0 {
                    *attrs = (*attrs & !14) | 16;
                }
            }
        }
        if !state.restricted.is_empty() {
            allowed.retain(|s| state.restricted.iter().any(|(sid, _)| s == sid));
        }
        if allowed.is_empty() {
            return Err(ERROR_ACCESS_DENIED);
        }
        state.write_restricted = false;
        state.restricted = allowed.into_iter().map(|sid| (sid, 7)).collect();
    }
    let modified = state.groups != prior.groups
        || state.user_attrs != prior.user_attrs
        || state.restricted != prior.restricted
        || state.privileges != prior.privileges
        || state.write_restricted != prior.write_restricted;
    state.filtered |= modified;
    // Report the actual CreateRestrictedToken filter flags. A standard
    // guest only has the traversal privilege, retained by this combination.
    Ok((modified, 1 | 4))
}

pub(super) fn data_access() -> Result<(), u32> {
    if let Some(token) = current_thread_impersonation_token() {
        if token.anonymous
            || token
                .snapshot()
                .software_level
                .is_some_and(|id| id <= CONSTRAINED)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SaferComputeTokenFromLevel(
    level: HANDLE,
    input: HANDLE,
    out: *mut HANDLE,
    flags: u32,
    reserved: LPVOID,
) -> BOOL {
    io::boolean((|| {
        let object = handles::get_as::<Object>(level).ok_or(ERROR_INVALID_HANDLE)?;
        let id = object.0.lock().unwrap().id;
        if flags & !15 != 0 || (flags & 10 != 0) != (!reserved.is_null()) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if flags & 2 == 0 || !out.is_null() {
            io::output(out)?;
        }
        if !reserved.is_null() {
            io::output(reserved.cast::<u32>())?;
            if !trustee::valid_outputs(&[(out as usize, 8), (reserved as usize, 4)]) {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        let source = if input.is_null() {
            let token = current_thread_impersonation_token()
                .unwrap_or_else(|| new_process_token_handle(0x000f_01ff));
            if token.anonymous {
                return Err(1347);
            }
            (*token).clone()
        } else {
            TokenObj::resolve(input, 2 | 8)?
        };
        let mut state = source.snapshot();
        let (modified, used) = filter(&mut state, id)?;
        if flags & 2 != 0 {
            // Compare-only never allocates a handle.
            return io::write(
                reserved.cast(),
                &if modified { u32::MAX } else { 0 }.to_le_bytes(),
            );
        }
        if flags & 8 != 0 {
            io::write(reserved.cast(), &used.to_le_bytes())?;
        }
        let result = if !modified && flags & 1 != 0 {
            std::ptr::null_mut()
        } else {
            // An ordinary guest caller is not permitted to mark software
            // restrictions inert. Preserve the source identity and access.
            handles::insert(source.duplicate(
                source.token_type,
                source.imp_level,
                source.access,
                state,
            ))
        };
        if let Err(code) = io::write(out.cast(), &(result as usize).to_le_bytes()) {
            if !result.is_null() {
                handles::close(result);
            }
            return Err(code);
        }
        Ok(())
    })())
}

fn executable(file: &str, from_shell: bool) -> Result<bool, u32> {
    let leaf = file.rsplit(['\\', '/']).next().unwrap_or_default();
    let Some((_, ext)) = leaf.rsplit_once('.') else {
        return Ok(false);
    };
    if ext.is_empty() || (from_shell && ext.eq_ignore_ascii_case("exe")) {
        return Ok(false);
    }
    if let Some(list) = registry_multi_string(true, POLICY, "ExecutableTypes")? {
        if !list.ends_with(&[0, 0]) {
            return Err(ERROR_INVALID_DATA);
        }
        for raw in list.split(|c| *c == 0).take_while(|s| !s.is_empty()) {
            let name = String::from_utf16(raw).map_err(|_| ERROR_INVALID_DATA)?;
            if name.trim_start_matches('.').eq_ignore_ascii_case(ext) {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    const TYPES:&str="ade adp bas bat chm cmd com cpl crt exe hlp hta inf ins isp js jse lnk mdb mde msc msi msp mst pcd pif pl reg scr shs url vb vbe vbs wsc wsf wsh";
    Ok(TYPES
        .split_ascii_whitespace()
        .any(|e| e.eq_ignore_ascii_case(ext)))
}
pub unsafe extern "win64" fn SaferiIsExecutableFileType(name: LPCWSTR, from_shell: u8) -> BOOL {
    match io::name(name.cast(), true, 32768).and_then(|file| executable(&file, from_shell != 0)) {
        Ok(true) => TRUE,
        Ok(false) => FALSE,
        Err(e) => super::err(e, FALSE),
    }
}

// Evaluate configured guest path rules only. The policy cannot be reduced
// to a default if another active rule would require certificate, hash,
// package, registry expansion or zone evidence.
fn policy_level(machine: bool, image: &str) -> Result<u32, u32> {
    let default = default_level(machine)?;
    let reg = registry().lock().unwrap();
    let hive = super::resolve_key_with_access(super::configured_hive(machine), 1 | 8)?;
    let root = super::join_reg_path(&hive, POLICY);
    let absolute = crate::path::absolute(image);
    let mut best = None;
    for id in LEVELS {
        let base = format!("{root}\\{id}\\");
        for (key, values) in reg.keys.range(base.clone()..) {
            let Some(rule) = key.strip_prefix(&base) else {
                break;
            };
            if values.is_empty() {
                continue;
            }
            if !rule.starts_with("paths\\") {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let data = values.get("itemdata").ok_or(ERROR_INVALID_DATA)?;
            if data.ty != super::REG_SZ || data.data.len() % 2 != 0 || data.data.len() > 65536 {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let raw = data
                .data
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>();
            let pattern = String::from_utf16(raw.strip_suffix(&[0]).unwrap_or(&raw))
                .map_err(|_| ERROR_INVALID_DATA)?;
            if pattern.is_empty() || pattern.contains(['\0', '%']) {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let pattern = pattern.replace('/', "\\");
            let target = if pattern.contains('\\') {
                &absolute
            } else {
                absolute.rsplit('\\').next().unwrap_or_default()
            };
            let matches = crate::kernel32::file::wildcard_match(&pattern, target)
                || target
                    .to_uppercase()
                    .starts_with(&(pattern.to_uppercase() + "\\"));
            if matches {
                let specificity = pattern.chars().filter(|c| !matches!(c, '*' | '?')).count();
                // Equal specificity favors the more restrictive level.
                if best.is_none_or(|(current, _)| specificity > current) {
                    best = Some((specificity, id));
                }
            }
        }
    }
    Ok(best.map_or(default, |(_, id)| id))
}

pub unsafe extern "win64" fn SaferIdentifyLevel(
    count: u32,
    properties: *const u8,
    out: *mut HANDLE,
    reserved: LPVOID,
) -> BOOL {
    io::boolean((|| {
        if !reserved.is_null() || count == 0 || count > 4096 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        io::output(out)?;
        let user = registry_dword(true, POLICY, "EvaluateUserScope")?.unwrap_or(0) != 0;
        let mut cursor = properties;
        let mut selected = (FULL, 1);
        for _ in 0..count {
            let header = io::read::<24>(cursor)?;
            let size = u32::from_le_bytes(header[..4].try_into().unwrap());
            let flags = u32::from_le_bytes(header[4..8].try_into().unwrap());
            if !matches!(size, 136 | 176) || flags & !0x101f != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            io::check(cursor as usize, size as usize, false)?;
            if flags & 1 == 0 || flags & !3 != 0 {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let ptr = usize::from_le_bytes(header[8..16].try_into().unwrap()) as *const u8;
            let name = io::name(ptr, true, 32768)?;
            if name.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            selected = selected.min((policy_level(true, &name)?, 1));
            if user {
                selected = selected.min((policy_level(false, &name)?, 2));
            }
            cursor = cursor.wrapping_add(size as usize);
        }
        issue(selected.1, selected.0, out)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::null_mut;

    #[test]
    fn local_rules_are_scoped_and_cannot_increase_rights() {
        unsafe {
            let mut level = null_mut();
            let mut out = null_mut();
            let mut result = u32::MAX;
            let info = (&mut result as *mut u32).cast();
            assert_eq!(SaferCreateLevel(2, NORMAL, 1, &mut level, null_mut()), TRUE);
            assert_eq!(
                SaferComputeTokenFromLevel(level, null_mut(), &mut out, 2, info),
                TRUE
            );
            assert_eq!(result, 0);
            assert_eq!(
                SaferComputeTokenFromLevel(level, null_mut(), &mut out, 1, null_mut()),
                TRUE
            );
            assert!(out.is_null());
            let mut id = CONSTRAINED;
            assert_eq!(
                SaferSetLevelInformation(level, 1, (&mut id as *mut u32).cast(), 4),
                TRUE
            );
            id = FULL;
            assert_eq!(
                SaferSetLevelInformation(level, 1, (&mut id as *mut u32).cast(), 4),
                FALSE
            );
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(
                SaferComputeTokenFromLevel(level, null_mut(), &mut out, 2, info),
                TRUE
            );
            assert_eq!(result, u32::MAX);
            assert!(out.is_null());
            assert_eq!(
                SaferComputeTokenFromLevel(level, null_mut(), &mut out, 8, info),
                TRUE
            );
            assert_eq!(result, 5);
            let state = TokenObj::resolve(out, 8).unwrap().snapshot();
            assert_eq!(state.restricted[0].0, build_sid(5, &[12]));
            assert_eq!(state.software_level, Some(CONSTRAINED));
            assert!(handles::close(out));
            assert_eq!(SaferCloseLevel(level), TRUE);
            assert_eq!(SaferCloseLevel(level), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn policy_size_negotiation_and_code_properties() {
        unsafe {
            let mut buf = [0x55u8; 22];
            let dst = buf.as_mut_ptr().add(1).cast();
            let mut need = 0;
            assert_eq!(
                SaferGetPolicyInformation(1, 1, 19, dst, &mut need, null_mut()),
                FALSE
            );
            assert_eq!(need, 20);
            assert_eq!(buf, [0x55; 22]);
            assert_eq!(
                SaferGetPolicyInformation(1, 1, 20, dst, &mut need, null_mut()),
                TRUE
            );
            assert_eq!((buf[0], buf[21]), (0x55, 0x55));
            let path = crate::strings::to_wide_z(r"C:\Example\File.ExE");
            assert_eq!(SaferiIsExecutableFileType(path.as_ptr(), 0), TRUE);
            assert_eq!(SaferiIsExecutableFileType(path.as_ptr(), 1), FALSE);
            let mut props = [0u8; 137];
            props[1] = 136;
            props[5] = 1;
            props[9..17].copy_from_slice(&(path.as_ptr() as usize).to_le_bytes());
            let mut level = null_mut();
            assert_eq!(
                SaferIdentifyLevel(1, props.as_ptr().add(1), &mut level, null_mut()),
                TRUE
            );
            assert_eq!(SaferCloseLevel(level), TRUE);
            props[1] = 128;
            assert_eq!(
                SaferIdentifyLevel(1, props.as_ptr().add(1), &mut level, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }
}
