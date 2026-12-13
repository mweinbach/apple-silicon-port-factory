use super::*;
use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
use std::ptr::null;

fn publish(apply: impl FnOnce(&mut Journal) -> Result<(), u32>) -> Result<(), u32> {
    snapshot().publish(apply)
}

#[test]
fn transaction_id_and_ownership_event_have_separate_lifetimes() {
    unsafe {
        let mut data = [0xcdu8; 16];
        let h = data.as_mut_ptr().add(1).cast::<MSIHANDLE>();
        let e = data.as_mut_ptr().add(7).cast::<HANDLE>();
        assert_eq!(
            MsiBeginTransactionA(null(), 0, h, e),
            ERROR_INVALID_PARAMETER
        );
        let name = b"setup\0".as_ptr();
        assert_eq!(MsiBeginTransactionA(name, 2, h, e), ERROR_INVALID_PARAMETER);
        assert_eq!(
            MsiBeginTransactionA(name, 0, null_mut(), e),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiBeginTransactionA(name, 0, h, null_mut()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(data, [0xcd; 16]);
        assert_eq!(MsiBeginTransactionA(name, 0, h, e), 0);
        let id = h.read_unaligned();
        let owned = e.read_unaligned();
        assert_ne!(id, 0);
        assert_eq!(WaitForSingleObject(owned, 0), 258);
        let unchanged = data;
        assert_eq!(
            MsiBeginTransactionW(to_wide_z("second").as_ptr(), 1, h, e),
            ERROR_INSTALL_ALREADY_RUNNING
        );
        assert_eq!(MsiJoinTransaction(0, 0, e), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(MsiJoinTransaction(id, 4, e), ERROR_INVALID_PARAMETER);
        assert_eq!(
            MsiJoinTransaction(id, 0, null_mut()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(data, unchanged);
        assert_eq!(MsiEndTransaction(2), ERROR_INVALID_PARAMETER);
        assert_eq!(MsiJoinTransaction(id, 3, e), 0);
        let joined = e.read_unaligned();
        assert_ne!(owned, joined);
        assert_eq!(CloseHandle(owned), TRUE);
        assert_eq!(WaitForSingleObject(joined, 0), 258);
        assert_eq!(MsiEndTransaction(1), 0);
        assert_eq!(MsiEndTransaction(0), ERROR_ACCESS_DENIED);
        assert_eq!(MsiJoinTransaction(id, 0, e), ERROR_INVALID_HANDLE_STATE);
        assert_eq!(MsiCloseHandle(id), ERROR_SUCCESS);
        assert_eq!(MsiCloseHandle(id), ERROR_INVALID_HANDLE);
        assert_eq!(CloseHandle(joined), TRUE);
        assert_eq!([data[0], data[5], data[6], data[15]], [0xcd; 4]);
    }
}

#[test]
fn journal_rolls_back_only_the_selected_transaction_or_failing_operation() {
    const ROOT: &str = r"Software\InstallerTransactionUnit\State";
    unsafe {
        let mut id = 0;
        let mut event = null_mut();
        let start = |id: &mut u32, event: &mut HANDLE| {
            assert_eq!(
                MsiBeginTransactionW(to_wide_z("multiple").as_ptr(), 1, id, event),
                0
            );
            assert_eq!(CloseHandle(*event), TRUE);
        };
        let value = || Key::open(HKCU, ROOT).and_then(|key| key.text("Name").unwrap());
        assert!(Key::open(HKCU, ROOT).is_none());
        start(&mut id, &mut event);
        publish(|changes| changes.text(HKCU, ROOT, "Name", "first")).unwrap();
        assert_eq!(value().as_deref(), Some("first"));
        assert_eq!(
            publish(|changes| {
                changes.text(HKCU, ROOT, "Name", "discard")?;
                changes.dword(HKCU, ROOT, "Number", 17)?;
                Err(ERROR_INSTALL_FAILURE)
            }),
            Err(ERROR_INSTALL_FAILURE)
        );
        assert_eq!(value().as_deref(), Some("first"));
        assert!(product::dword(&Key::open(HKCU, ROOT).unwrap(), "Number")
            .unwrap()
            .is_none());
        assert_eq!(MsiEndTransaction(1), 0);
        assert_eq!(MsiCloseHandle(id), 0);
        assert_eq!(value().as_deref(), Some("first"));
        start(&mut id, &mut event);
        publish(|j| j.text(HKCU, ROOT, "Name", "temporary")).unwrap();
        assert_eq!(MsiCloseHandle(id), 0);
        assert_eq!(value().as_deref(), Some("first"));
        start(&mut id, &mut event);
        let remove = |j: &mut Journal| {
            j.clear(HKCU, ROOT, "Name")?;
            j.remove_empty(HKCU, ROOT)
        };
        publish(remove).unwrap();
        assert!(Key::open(HKCU, ROOT).is_none());
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(id), 0);
        assert_eq!(value().as_deref(), Some("first"));
        publish(remove).unwrap();
        publish(|j| j.remove_empty(HKCU, r"Software\InstallerTransactionUnit")).unwrap();
    }
}

#[test]
fn prepared_work_cannot_enter_or_escape_a_transaction_or_replace_later_work() {
    let unchanged =
        |_: &mut Journal| -> Result<(), u32> { panic!("executed a stale package plan") };
    unsafe {
        let before = snapshot();
        let (mut id, mut event) = (0, null_mut());
        assert_eq!(
            MsiBeginTransactionA(b"delayed\0".as_ptr(), 0, &mut id, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        assert_eq!(
            before.publish(unchanged),
            Err(ERROR_INSTALL_ALREADY_RUNNING)
        );
        let inside = snapshot();
        assert_eq!(MsiEndTransaction(1), 0);
        assert_eq!(MsiCloseHandle(id), ERROR_SUCCESS);
        assert_eq!(
            inside.publish(unchanged),
            Err(ERROR_INSTALL_ALREADY_RUNNING)
        );
        let committed = snapshot();
        publish(|_| Ok(())).unwrap();
        assert_eq!(
            committed.publish_with_patches(Default::default(), unchanged),
            Err(ERROR_INSTALL_ALREADY_RUNNING)
        );
        assert_eq!(
            MsiBeginTransactionA(b"abandon\0".as_ptr(), 0, &mut id, &mut event),
            0
        );
        assert_eq!(CloseHandle(event), TRUE);
        let abandoned = snapshot();
        assert_eq!(MsiCloseHandle(id), ERROR_SUCCESS);
        assert_eq!(
            abandoned.publish(unchanged),
            Err(ERROR_INSTALL_ALREADY_RUNNING)
        );
    }
}

#[test]
fn an_active_package_prevents_reentrant_commit_join_and_nested_installation() {
    let mut id = 0;
    let mut event = null_mut();
    let name = to_wide_z("in progress");
    unsafe {
        assert_eq!(
            MsiBeginTransactionW(name.as_ptr(), 0, &mut id, &mut event),
            0
        );
        let previous = event;
        {
            let _operation = enter().unwrap();
            assert_eq!(enter().err(), Some(ERROR_INSTALL_ALREADY_RUNNING));
            assert_eq!(MsiEndTransaction(1), ERROR_INSTALL_ALREADY_RUNNING);
            assert_eq!(MsiEndTransaction(0), ERROR_INSTALL_ALREADY_RUNNING);
            assert_eq!(
                MsiJoinTransaction(id, 0, &mut event),
                ERROR_INSTALL_ALREADY_RUNNING
            );
            assert_eq!(event, previous);
            assert_eq!(
                MsiJoinTransaction(0, 0, &mut event),
                ERROR_INVALID_HANDLE_STATE
            );
            assert_eq!(WaitForSingleObject(previous, 0), 258);
        }
        assert_eq!(MsiEndTransaction(0), 0);
        assert_eq!(MsiCloseHandle(id), 0);
        assert_eq!(CloseHandle(previous), TRUE);
        let _operation = enter().unwrap();
        let old = id;
        assert_eq!(
            MsiBeginTransactionW(name.as_ptr(), 0, &mut id, &mut event),
            ERROR_INSTALL_ALREADY_RUNNING
        );
        assert_eq!(id, old);
        assert_eq!(event, previous);
    }
}

#[test]
fn installer_5_migration_ignores_all_arguments_and_preserves_error_and_cache() {
    type Migrate = unsafe extern "win64" fn(LPVOID, LPVOID, LPVOID, u32) -> u32;
    let old = crate::teb::last_error();
    let before = snapshot();
    let mut raw = [0xa5u8; 21];
    for call in [
        Migrate10CachedPackagesA as Migrate,
        Migrate10CachedPackagesW,
    ] {
        unsafe {
            crate::teb::set_last_error(0x1e42);
            assert_eq!(call(null_mut(), null_mut(), null_mut(), 0), 0);
            assert_eq!(crate::teb::last_error(), 0x1e42);
            let unaligned = raw.as_mut_ptr().add(1).cast();
            assert_eq!(call(unaligned, 1usize as LPVOID, unaligned, u32::MAX), 0);
            assert_eq!(crate::teb::last_error(), 0x1e42);
        }
        assert_eq!(raw, [0xa5; 21]);
    }
    let after = snapshot();
    assert!(Arc::ptr_eq(&before.patches, &after.patches));
    assert!(Arc::ptr_eq(&before.transforms, &after.transforms));
    crate::teb::set_last_error(old);
}
