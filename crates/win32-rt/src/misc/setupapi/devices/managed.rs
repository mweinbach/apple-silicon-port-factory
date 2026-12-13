//! SetupDi device lifecycle in a guest-owned ROOT namespace. Device instance
//! creation, duplicate checks, generated IDs and retained set elements follow
//! Wine 12.0-rc2 dlls/setupapi/{devinst.c,tests/devinst.c}, copyright 2000
//! Andreas Mohr for CodeWeavers. Callback and alias rules from Microsoft
//! Learn SetupDiRegisterDeviceInfo and SetupDiGetDeviceInterfaceAlias.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::setupapi::cfgmgr::local as roots;
use std::ptr::null_mut;

const ERROR_DEVINST_ALREADY_EXISTS: u32 = 0xe000_0207;
const ERROR_DUPLICATE_FOUND: u32 = 0xe000_0202;

pub(super) fn setup_status(cr: u32) -> u32 {
    match cr {
        0x0d => ERROR_NO_SUCH_DEVINST,
        0x10 => ERROR_DEVINST_ALREADY_EXISTS,
        0x1e => ERROR_INVALID_DEVINST_NAME,
        0x36 => 0xe000_021b,
        0x37 => ERROR_NO_SUCH_DEVICE_INTERFACE,
        _ => cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER),
    }
}

pub(super) fn discard_provisional(set: HANDLE, entry: &DevEntry) {
    if let DevEntry::Guest(node, _) = entry {
        if !node.removed() && !node.present() {
            if let Err(cr) = roots::remove(node, Some(set as usize)) {
                log::warn!("Failed to retire provisional device, CONFIGRET {cr:#x}");
            }
        }
    }
}

unsafe fn create_device<T: Unit>(
    set: HANDLE,
    name: *const T,
    class: *const u8,
    description: *const T,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> Result<(), u32> {
    let name = optional_input(name)?.ok_or(ERROR_INVALID_DEVINST_NAME)?;
    let description = optional_input(description)?;
    if name.is_empty() || name.encode_utf16().count() >= MAX_DEVICE_ID_LEN {
        return Err(ERROR_INVALID_DEVINST_NAME);
    }
    if flags & !3 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let class = optional_class(class)?.ok_or(ERROR_INVALID_PARAMETER)?;
    access(set, |list| {
        if list.class.is_some_and(|g| g != class) {
            return Err(ERROR_CLASS_MISMATCH);
        }
        Ok(())
    })?;
    let node = roots::create(
        &name,
        flags & 1 != 0,
        class,
        description,
        set as usize,
        true,
    )
    .map_err(setup_status)?;
    let entry = DevEntry::Guest(node, None);
    let mut inserted = false;
    let result = access(set, |list| {
        let index = list.insert(entry.clone(), false, parent);
        inserted = true;
        let record = &mut list.devices[index];
        if flags & 2 != 0 {
            drivers::inherit_class(&list.install, &mut record.install);
        }
        // A bad output cbSize does not undo a successful creation.
        if !out.is_null() {
            record.write_device(out)?;
        }
        Ok(())
    });
    if !inserted {
        discard_provisional(set, &entry);
    }
    result
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInfoA(
    set: HANDLE,
    name: LPCSTR,
    class: *const u8,
    description: LPCSTR,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(create_device(
        set,
        name,
        class,
        description,
        parent,
        flags,
        out,
    ))
}
pub unsafe extern "win64" fn SetupDiCreateDeviceInfoW(
    set: HANDLE,
    name: LPCWSTR,
    class: *const u8,
    description: LPCWSTR,
    parent: HWND,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    finish(create_device(
        set,
        name,
        class,
        description,
        parent,
        flags,
        out,
    ))
}

unsafe fn compare(
    set: HANDLE,
    data: *mut u8,
    current: &DevEntry,
    callback: usize,
    context: LPVOID,
    duplicate: *mut u8,
) -> Result<(), u32> {
    if !duplicate.is_null() {
        check_output(duplicate)?;
    }
    let mut candidates = cfgmgr::snapshot(
        *current.class_guid() == GUID_HIDCLASS,
        *current.class_guid() == GUID_DEVCLASS_DISPLAY,
    );
    candidates.extend(roots::entries(false, false));
    for candidate in candidates
        .into_iter()
        .filter(|c| c.dev_inst() != current.dev_inst() && c.class_guid() == current.class_guid())
    {
        if !crate::kernel32::threadpool::valid_callback(callback) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut info = [0u8; 32];
        info[0] = 32;
        let (token, existing) = access(set, |list| {
            let count = list.devices.len();
            let index = list.insert(candidate, false, null_mut());
            let record = &list.devices[index];
            record.write_device(info.as_mut_ptr())?;
            Ok((record.device, index < count))
        })?;
        // A compare procedure may query, delete or even destroy the set.
        // Neither set nor registry locks can be held across this boundary.
        let status = crate::call_guest8(
            callback,
            set as u64,
            data as u64,
            info.as_mut_ptr() as u64,
            context as u64,
            0,
            0,
            0,
            0,
        ) as u32;
        access(set, |list| {
            let index = list
                .devices
                .iter()
                .position(|record| record.device == token)
                .ok_or(ERROR_NO_SUCH_DEVINST)?;
            if status == ERROR_DUPLICATE_FOUND && !duplicate.is_null() {
                list.devices[index].write_device(duplicate)?;
            } else if !existing {
                list.devices.remove(index);
                if list.selected == Some(token) {
                    list.selected = None;
                }
            }
            let updated = &list.devices[list.index(data, false)?].entry;
            if updated.dev_inst() != current.dev_inst() {
                return Err(ERROR_NO_SUCH_DEVINST);
            }
            if status == 0 {
                Ok(())
            } else {
                Err(status)
            }
        })?;
    }
    Ok(())
}

unsafe fn register(
    set: HANDLE,
    data: *mut u8,
    flags: u32,
    callback: usize,
    context: LPVOID,
    duplicate: *mut u8,
) -> Result<(), u32> {
    let current = entry(set, data, false)?;
    if flags & !1 != 0 || (callback != 0 && flags == 0) {
        return Err(ERROR_INVALID_FLAGS);
    }
    let DevEntry::Guest(node, _) = &current else {
        // Built-in records are already registered and cannot be replaced.
        return if matches!(current, DevEntry::Root) {
            Err(5)
        } else {
            Ok(())
        };
    };
    if node.present() {
        return Ok(());
    }
    if callback != 0 {
        if !crate::kernel32::threadpool::valid_callback(callback) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        compare(set, data, &current, callback, context, duplicate)?;
    }
    // Driverless records have no boot configuration detection signature.
    // Matching the same class or hardware ID alone is not a duplicate.
    if !accessible(data as usize, 32, true) {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    roots::register(node).map_err(setup_status)?;
    data.add(20).cast::<u32>().write_unaligned(node.inst);
    Ok(())
}

pub unsafe extern "win64" fn SetupDiRegisterDeviceInfo(
    set: HANDLE,
    data: *mut u8,
    flags: u32,
    callback: usize,
    context: LPVOID,
    duplicate: *mut u8,
) -> BOOL {
    finish(register(set, data, flags, callback, context, duplicate))
}

pub unsafe extern "win64" fn SetupDiRemoveDevice(set: HANDLE, data: *const u8) -> BOOL {
    finish(entry(set, data, false).and_then(|entry| match entry {
        DevEntry::Guest(node, _) => roots::remove(&node, None).map_err(setup_status),
        _ => Err(5),
    }))
}

pub(super) unsafe fn attach_endpoint(
    set: HANDLE,
    device: usize,
    entry: DevEntry,
    out: *mut u8,
) -> Result<(), u32> {
    access(set, |list| {
        let index = list
            .devices
            .iter()
            .position(|r| r.device == device)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let position = list.attach(index, entry);
        if !out.is_null() {
            list.devices[index].interfaces[position]
                .write_interface(out, &InterfaceDefaults::default())?;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn SetupDiGetDeviceInterfaceAlias(
    set: HANDLE,
    data: *const u8,
    class: *const u8,
    out: *mut u8,
) -> BOOL {
    finish((|| {
        let class = optional_class(class)?.ok_or(ERROR_INVALID_PARAMETER)?;
        check_output(out)?;
        let (device, original) = access(set, |list| {
            let (index, link) = list.attached(data)?;
            let record = &list.devices[index];
            Ok((record.device, record.interfaces[link].entry.clone()))
        })?;
        let alias = roots::alias(&original, class).ok_or(ERROR_NO_SUCH_DEVICE_INTERFACE)?;
        attach_endpoint(set, device, alias, out)
    })())
}

pub unsafe extern "win64" fn SetupDiRemoveDeviceInterface(set: HANDLE, data: *mut u8) -> BOOL {
    finish((|| {
        let current = entry(set, data, true)?;
        check_output(data)?;
        roots::detach(&current).map_err(setup_status)?;
        let flags = data.add(20).cast::<u32>();
        flags.write_unaligned((flags.read_unaligned() & !SPINT_ACTIVE) | SPINT_REMOVED);
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const SETUP: [u8; 16] = crate::com::guid("8c0f003a-8455-4728-b195-21345ed84551").to_bytes();
    const FIRST: [u8; 16] = crate::com::guid("9c9a0131-0000-4738-a955-8bde79407c60").to_bytes();
    const SECOND: [u8; 16] = crate::com::guid("9c9a0132-0000-4738-a955-8bde79407c60").to_bytes();

    unsafe fn data(bytes: &mut [u8; 34]) -> *mut u8 {
        let p = bytes.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(32);
        p
    }

    #[test]
    fn creation_registration_cross_set_lookup_and_scoped_cleanup() {
        unsafe {
            let set = SetupDiCreateDeviceInfoList(SETUP.as_ptr(), null_mut());
            let mut raw = [0xcc; 34];
            let p = data(&mut raw);
            let name = b"GuestDevice\0".as_ptr();
            assert_eq!(
                SetupDiCreateDeviceInfoA(set, name, FIRST.as_ptr(), null(), null_mut(), 1, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_CLASS_MISMATCH);
            assert_eq!(
                SetupDiCreateDeviceInfoA(
                    set,
                    name,
                    SETUP.as_ptr(),
                    b"Guest description\0".as_ptr(),
                    null_mut(),
                    1,
                    p
                ),
                TRUE
            );
            let node = p.add(20).cast::<u32>().read_unaligned();
            let mut id = [0u8; 200];
            assert_eq!(
                SetupDiGetDeviceInstanceIdA(set, p, id.as_mut_ptr(), 200, null_mut()),
                TRUE
            );
            assert_eq!(
                crate::strings::from_ansi(id.as_ptr()),
                r"ROOT\GUESTDEVICE\0000"
            );
            let mut found = 0;
            assert_eq!(CM_Locate_DevNodeA(&mut found, id.as_ptr(), 0), 0xd);
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, p, 0, 0, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(CM_Locate_DevNodeA(&mut found, id.as_ptr(), 0), 0);
            assert_eq!(found, node);
            let second = SetupDiGetClassDevsA(
                SETUP.as_ptr(),
                b"ROOT\0".as_ptr(),
                null_mut(),
                DIGCF_PRESENT,
            );
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(SetupDiEnumDeviceInfo(second, 0, p), TRUE);
            assert_eq!(p.add(20).cast::<u32>().read_unaligned(), node);
            assert_eq!(SetupDiRemoveDevice(second, p), TRUE);
            assert_eq!(SetupDiRemoveDevice(second, p), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_SUCH_DEVINST);
            assert_eq!(CM_Locate_DevNodeA(&mut found, id.as_ptr(), 1), 0xd);
            assert_eq!(SetupDiDeleteDeviceInfo(second, p), TRUE);
            assert_eq!(
                SetupDiCreateDeviceInfoA(
                    second,
                    id.as_ptr(),
                    SETUP.as_ptr(),
                    null(),
                    null_mut(),
                    0,
                    p
                ),
                TRUE
            );
            let unregistered = p.add(20).cast::<u32>().read_unaligned();
            assert_ne!(node, unregistered);
            assert_eq!(SetupDiDestroyDeviceInfoList(second), TRUE);
            assert_eq!(CM_Get_Device_ID_Size(&mut found, unregistered, 0), 5);
            assert_eq!((raw[0], raw[33]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn aliases_match_device_and_reference_with_independent_interface_tokens() {
        unsafe {
            let set = SetupDiCreateDeviceInfoList(SETUP.as_ptr(), null_mut());
            let (mut raw, mut one, mut two, mut alias) =
                ([0xcc; 34], [0xcc; 34], [0xcc; 34], [0xcc; 34]);
            let p = data(&mut raw);
            let a = data(&mut one);
            let b = data(&mut two);
            let output = data(&mut alias);
            let reference = b"endpoint\0".as_ptr();
            assert_eq!(
                SetupDiCreateDeviceInfoA(
                    set,
                    b"AliasTest\0".as_ptr(),
                    SETUP.as_ptr(),
                    null(),
                    null_mut(),
                    1,
                    p
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, p, 0, 0, null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, p, FIRST.as_ptr(), reference, 0, a),
                TRUE
            );
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, p, SECOND.as_ptr(), null(), 0, b),
                TRUE
            );
            assert_eq!(
                SetupDiGetDeviceInterfaceAlias(set, a, SECOND.as_ptr(), output),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_SUCH_DEVICE_INTERFACE);
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, p, SECOND.as_ptr(), reference, 0, b),
                TRUE
            );
            assert_eq!(
                SetupDiGetDeviceInterfaceAlias(set, a, SECOND.as_ptr(), output),
                TRUE
            );
            assert_eq!(alias, two);
            assert_ne!(one, two);
            let path = entry(set, a, true)
                .unwrap()
                .interface_path()
                .unwrap()
                .to_string();
            let target = entry(set, b, true)
                .unwrap()
                .interface_path()
                .unwrap()
                .to_string();
            let from = crate::strings::to_wide_z(&path);
            let mut bytes = [0xccu8; 604];
            let buf = bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut len = 1;
            assert_eq!(
                CM_Get_Device_Interface_AliasW(from.as_ptr(), SECOND.as_ptr(), buf, &mut len, 0),
                0x1a
            );
            assert_eq!(len as usize, target.len() + 1);
            assert_eq!(bytes, [0xccu8; 604]);
            assert_eq!(
                CM_Get_Device_Interface_AliasW(from.as_ptr(), SECOND.as_ptr(), buf, &mut len, 0),
                0
            );
            assert_eq!(crate::strings::from_wide(buf), target);
            assert_eq!(bytes[1 + len as usize * 2], 0xcc);
            assert_eq!(SetupDiRemoveDeviceInterface(set, b), TRUE);
            assert_eq!(b.add(20).cast::<u32>().read_unaligned(), SPINT_REMOVED);
            assert_eq!(
                CM_Get_Device_Interface_AliasW(from.as_ptr(), SECOND.as_ptr(), buf, &mut len, 0),
                0x37
            );
            assert_eq!(SetupDiDeleteDeviceInterfaceData(set, b), TRUE);
            assert_eq!(SetupDiRemoveDevice(set, p), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
