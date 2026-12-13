//! Security descriptors belong to the shared window station/desktop,
//! while granted rights persist on each open handle. The normal guest
//! AccessCheck evaluator enforces subsequent opens, with no host ACLs.
//! ABI from Wine 12 dlls/user32/winstation.c, 2002/2005 Alexandre
//! Julliard, LGPL-2.1-or-later.

use super::*;
use crate::advapi32::{self, Security};

const OWNER_GROUP_DACL: u32 = 7;
const DACL: u32 = 4;
const INVALID_DESCRIPTOR: u32 = 1338;

#[derive(Default)]
pub(super) struct Descriptor(Mutex<Option<Security>>);

impl Descriptor {
    fn initial() -> Result<Security, u32> {
        // The original desktop grants the current guest its full station
        // or desktop rights. Encode that policy as a single allow ACE.
        let user = advapi32::token_user_sid();
        let acl_len = 16 + user.len();
        let mut sd = vec![0u8; 20 + acl_len];
        sd[0] = 1;
        sd[2..4].copy_from_slice(&0x800cu16.to_le_bytes());
        sd[16..20].copy_from_slice(&20u32.to_le_bytes());
        sd[20] = 2;
        sd[22..24].copy_from_slice(&(acl_len as u16).to_le_bytes());
        sd[24] = 1;
        sd[30..32].copy_from_slice(&((8 + user.len()) as u16).to_le_bytes());
        sd[32..36].copy_from_slice(&GENERIC_ALL.to_le_bytes());
        sd[36..].copy_from_slice(&user);
        let mut default = Security::default();
        default.merge(DACL, &Security::read(sd.as_ptr(), DACL)?);
        Ok(default)
    }

    fn with<R>(&self, op: impl FnOnce(&mut Security) -> R) -> Result<R, u32> {
        let mut state = self.0.lock().unwrap();
        if state.is_none() {
            *state = Some(Self::initial()?);
        }
        Ok(op(state.as_mut().unwrap()))
    }

    pub(super) fn allowed(&self, request: u32, desktop: bool) -> Result<u32, u32> {
        let sd = self.with(|d| d.selected(OWNER_GROUP_DACL))?;
        let mapping = generic_mapping(desktop);
        advapi32::user_object_check(&sd, request, mapping).map(|mask| mask & mapping[3])
    }
}

unsafe fn authorize(
    handle: HANDLE,
    info: *const u32,
    writing: bool,
) -> Result<(Arc<OpenObject>, u32), u32> {
    let object = handles::get_as::<OpenObject>(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    if info.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(info as usize, 4, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let selected = info.read_unaligned();
    let required = advapi32::user_object_access(selected, writing)?;
    if object.access & required != required {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((object, selected))
}

unsafe fn query(
    handle: HANDLE,
    info: *const u32,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> Result<(), u32> {
    let (handle, info) = authorize(handle, info, false)?;
    if !guest::valid(needed as usize, 4, true) {
        return Err(err::ERROR_NOACCESS);
    }
    let data = handle.object.security.with(|v| v.selected(info))?;
    let len = data.len() as u32;
    if output.is_null() || capacity < len {
        needed.write_unaligned(len);
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest::valid(output as usize, data.len(), true) {
        return Err(err::ERROR_NOACCESS);
    }
    needed.write_unaligned(len);
    std::ptr::copy_nonoverlapping(data.as_ptr(), output, data.len());
    Ok(())
}

pub unsafe extern "win64" fn GetUserObjectSecurity(
    handle: HANDLE,
    info: *const u32,
    output: *mut u8,
    capacity: u32,
    needed: *mut u32,
) -> BOOL {
    as_bool(query(handle, info, output, capacity, needed))
}

unsafe fn set(handle: HANDLE, info: *const u32, sd: *const u8) -> Result<(), u32> {
    let (handle, info) = authorize(handle, info, true)?;
    if sd.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(sd as usize, 20, false) {
        return Err(err::ERROR_NOACCESS);
    }
    if sd.add(2).cast::<u16>().read_unaligned() & 0x8000 == 0 {
        return Err(INVALID_DESCRIPTOR);
    }
    let update = Security::read(sd, info)?;
    handle.object.security.with(|d| d.merge(info, &update))
}

pub unsafe extern "win64" fn SetUserObjectSecurity(
    handle: HANDLE,
    info: *const u32,
    sd: *const u8,
) -> BOOL {
    as_bool(set(handle, info, sd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn handles_share_descriptor_but_keep_their_open_access() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let name = b"UserObjectRights\0".as_ptr();
            let writer = CreateWindowStationA(name, 1, GENERIC_ALL, null()) as HANDLE;
            let reader = OpenWindowStationA(name, FALSE, GENERIC_READ) as HANDLE;
            assert!(!writer.is_null() && !reader.is_null());
            let mut needed = 0;
            assert_eq!(
                GetUserObjectSecurity(reader, &DACL, null_mut(), 0, &mut needed),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(needed > 28);
            let mut buffer = vec![0xeeu8; needed as usize + 2];
            let sd = buffer.as_mut_ptr().add(1);
            assert_eq!(
                GetUserObjectSecurity(reader, &DACL, sd, needed - 1, &mut needed),
                FALSE
            );
            assert!(buffer.iter().all(|&v| v == 0xee));
            assert_eq!(
                GetUserObjectSecurity(reader, &DACL, sd, needed, &mut needed),
                TRUE
            );
            assert_eq!(buffer[0], 0xee);
            assert_eq!(buffer[needed as usize + 1], 0xee);
            assert_eq!(advapi32::descriptor::valid_relative(sd, needed, DACL), 1);
            let mut denied = [0u8; 28];
            denied[0] = 1;
            denied[2..4].copy_from_slice(&0x8004u16.to_le_bytes());
            denied[16] = 20;
            denied[20] = 2;
            denied[22] = 8;
            assert_eq!(SetUserObjectSecurity(reader, &DACL, denied.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(SetUserObjectSecurity(writer, &DACL, denied.as_ptr()), TRUE);
            assert_eq!(OpenWindowStationA(name, FALSE, WINSTA_ENUMDESKTOPS), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            let mut observed = [0u8; 28];
            assert_eq!(
                GetUserObjectSecurity(reader, &DACL, observed.as_mut_ptr(), 28, &mut needed),
                TRUE
            );
            assert_eq!(observed, denied);
            assert_eq!(SetUserObjectSecurity(writer, &DACL, sd), TRUE);
            let restored = OpenWindowStationA(name, FALSE, WINSTA_ENUMDESKTOPS);
            assert_ne!(restored, 0);
            assert_eq!(CloseWindowStation(restored), TRUE);
            assert_eq!(CloseWindowStation(reader as usize), TRUE);
            assert_eq!(CloseWindowStation(writer as usize), TRUE);
            assert_eq!(
                GetUserObjectSecurity(reader, &DACL, null_mut(), 0, &mut needed),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }
}
