// SPDX-License-Identifier: LGPL-2.1-or-later
//! MsiNotifySidChange updates the guest Installer's SID-indexed user data
//! and managed registration. No token, profile, host identity, machine
//! assignment or unrelated registry branch is changed.

use super::*;
use crate::advapi32::ConvertStringSidToSidW;
use crate::kernel32::memory::LocalFree;

// Convert both ways before using a string as a registry leaf. Numeric SID
// spellings must resolve to the same key. Never move the machine context.
fn canonical<T>(p: *const T) -> Result<String, u32> {
    let text = input::text(p)?;
    if !text
        .get(..4)
        .is_some_and(|s| s.eq_ignore_ascii_case("S-1-"))
        || text.len() > 255
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let failure = || match crate::teb::last_error() {
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY => ERROR_OUTOFMEMORY,
        _ => ERROR_INVALID_PARAMETER,
    };
    let mut sid = null_mut();
    let mut wide = null_mut();
    unsafe {
        if ConvertStringSidToSidW(to_wide_z(&text).as_ptr(), &mut sid) == FALSE {
            return Err(failure());
        }
        let result = if ConvertSidToStringSidW(sid.cast(), &mut wide) == FALSE {
            Err(failure())
        } else {
            let value = read_wide_z(wide, 256);
            LocalFree(wide.cast());
            if value == LOCAL_SYSTEM {
                Err(ERROR_INVALID_PARAMETER)
            } else {
                Ok(value)
            }
        };
        LocalFree(sid);
        result
    }
}

// Both immutable cache maps must follow a guest SID rename atomically.
type Cache<T> = Arc<BTreeMap<Instance, Arc<T>>>;
fn move_user<T>(before: &Cache<T>, from: &str, to: &str) -> Result<Cache<T>, u32> {
    if !before.keys().any(|(_, sid, _)| sid == from) {
        return Ok(before.clone());
    }
    let mut moved = BTreeMap::new();
    for ((context, sid, code), overlay) in before.iter() {
        if sid == to {
            return Err(ERROR_FUNCTION_FAILED);
        }
        let user = if sid == from { to } else { sid };
        moved.insert((*context, user.to_string(), code.clone()), overlay.clone());
    }
    Ok(Arc::new(moved))
}

fn notify<T>(old: *const T, new: *const T) -> Result<(), u32> {
    let _pin = install137::ContextPin::acquire(true)?;
    let from = canonical(old)?;
    let to = canonical(new)?;
    if from == to {
        return Ok(());
    }
    let start = transaction::snapshot();
    let patches = move_user(&start.patches, &from, &to)?;
    let transforms = move_user(&start.transforms, &from, &to)?;
    start
        .publish_updates(patches, transforms, |journal| {
            for branch in ["UserData", "Managed"] {
                journal.move_user(branch, &from, &to)?;
            }
            Ok(())
        })
        .map_err(|error| match error {
            ERROR_OUTOFMEMORY | ERROR_NOT_ENOUGH_MEMORY => ERROR_OUTOFMEMORY,
            _ => ERROR_FUNCTION_FAILED,
        })
}

fn change<T>(old: *const T, new: *const T) -> u32 {
    let saved = crate::teb::last_error();
    let rc = notify(old, new).err().unwrap_or(ERROR_SUCCESS);
    crate::teb::set_last_error(saved);
    rc
}

pub unsafe extern "win64" fn MsiNotifySidChangeA(old: LPCSTR, new: LPCSTR) -> u32 {
    change(old, new)
}

pub unsafe extern "win64" fn MsiNotifySidChangeW(old: LPCWSTR, new: LPCWSTR) -> u32 {
    change(old, new)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use crate::kernel32::threads::CloseHandle;
    use std::ptr::null;

    const FROM: &str = "S-1-5-21-51200-992-97109-76001";
    const TO: &str = "S-1-5-21-51200-992-97109-76002";

    fn key(branch: &str, sid: &str) -> String {
        format!(r"{INSTALLER}\{branch}\{sid}")
    }

    #[test]
    fn guest_sid_rename_preserves_subtrees_open_handles_and_rollback() {
        unsafe {
            let _old = Fixture::new(HKLM, key("UserData", FROM));
            let product = Fixture::with_value(
                format!(r"{}\Products", key("UserData", FROM)),
                "marker",
                "retained",
            );
            let managed = Fixture::with_value(key("Managed", FROM), "kind", "application");
            let mut event = null_mut();
            let mut id = 0;
            assert_eq!(
                MsiBeginTransactionA(b"sid\0".as_ptr(), 0, &mut id, &mut event),
                0
            );
            assert_eq!(CloseHandle(event), TRUE);
            assert_eq!(
                MsiNotifySidChangeA(format!("{FROM}\0").as_ptr(), format!("{TO}\0").as_ptr()),
                0
            );
            assert!(Key::open(HKLM, &key("UserData", FROM)).is_none());
            assert!(Key::open(HKLM, &key("Managed", FROM)).is_none());
            let new_product =
                Key::open(HKLM, &format!(r"{}\Products", key("UserData", TO))).unwrap();
            assert_eq!(
                new_product.text("marker").unwrap().as_deref(),
                Some("retained")
            );
            assert_eq!(
                product.key.text("marker").unwrap().as_deref(),
                Some("retained")
            );
            assert_eq!(
                managed.key.text("kind").unwrap().as_deref(),
                Some("application")
            );
            assert_eq!(MsiEndTransaction(0), 0);
            assert_eq!(MsiCloseHandle(id), 0);
            assert!(Key::open(HKLM, &key("UserData", FROM)).is_some());
            assert!(Key::open(HKLM, &key("Managed", FROM)).is_some());
            assert!(Key::open(HKLM, &key("UserData", TO)).is_none());
        }
    }

    #[test]
    fn sid_collision_rolls_back_prior_branch_and_rejects_invalid_or_machine_targets() {
        let old = to_wide_z(FROM);
        let new = to_wide_z(TO);
        unsafe {
            assert_eq!(
                MsiNotifySidChangeW(old.as_ptr(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiNotifySidChangeW(old.as_ptr(), to_wide_z(LOCAL_SYSTEM).as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiNotifySidChangeA(b"S-1-5-1\\Other\0".as_ptr(), b"S-1-5-7\0".as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            let _data = Fixture::new(HKLM, key("UserData", FROM));
            let _managed = Fixture::new(HKLM, key("Managed", FROM));
            let _collision = Fixture::new(HKLM, key("Managed", TO));
            assert_eq!(
                MsiNotifySidChangeW(old.as_ptr(), new.as_ptr()),
                ERROR_FUNCTION_FAILED
            );
            assert!(Key::open(HKLM, &key("UserData", FROM)).is_some());
            assert!(Key::open(HKLM, &key("UserData", TO)).is_none());
            assert!(Key::open(HKLM, &key("Managed", TO)).is_some());
        }
    }
}
