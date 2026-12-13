// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::path::tests::scoped_mount_for_test;
use std::fs;
use std::os::unix::fs::symlink;
use std::ptr::null;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static UNIQUE: AtomicU32 = AtomicU32::new(1);
        let dir = std::env::temp_dir().join(format!(
            "msi-log-{}-{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        enable(0, None, 0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

unsafe fn session() -> MSIHANDLE {
    let mut db = 0;
    assert_eq!(
        MsiOpenDatabaseW(to_wide_z("").as_ptr(), MSIDBOPEN_CREATE as LPCWSTR, &mut db),
        0
    );
    let mut h = 0;
    assert_eq!(
        MsiOpenPackageExW(to_wide_z(&format!("#{db}")).as_ptr(), 1, &mut h),
        0
    );
    assert_eq!(MsiCloseHandle(db), 0);
    h
}

#[test]
fn session_logs_filter_retain_open_destination_and_exclude_property_values() {
    unsafe {
        let root = Temp::new();
        let _mount = scoped_mount_for_test("T:", &root.0);
        let first = root.0.join("initial.log");
        let second = root.0.join("errors.log");
        fs::write(&first, b"old").unwrap();
        fs::write(&second, b"retained\r\n").unwrap();
        assert_eq!(
            MsiEnableLogA(INFO | START, c"T:\\initial.log".as_ptr().cast(), FLUSH),
            0
        );
        assert_eq!(fs::read(&first).unwrap(), b"");
        let original = session();
        assert_eq!(MsiGetMode(original, 4), TRUE);
        assert_eq!(automation("e+!", r"T:\errors.log".to_owned()), 0);
        let errors = session();
        assert_eq!(MsiEnableLogW(u32::MAX, null(), 0), 0);
        let disabled = session();
        assert_eq!(MsiGetMode(disabled, 4), FALSE);
        for h in [original, errors, disabled] {
            assert_eq!(
                MsiSetPropertyW(h, to_wide_z("Value").as_ptr(), to_wide_z("hidden").as_ptr()),
                0
            );
            assert_eq!(MsiDoActionW(h, to_wide_z("MissingAction").as_ptr()), 1626);
            assert_eq!(MsiCloseHandle(h), 0);
        }
        let first = fs::read_to_string(&first).unwrap();
        assert!(
            first.contains("Session opened.") && first.contains("Action start: MissingAction.")
        );
        assert!(!first.contains("hidden") && !first.contains("1626"));
        assert_eq!(
            fs::read_to_string(&second).unwrap(),
            "retained\r\nMSI (c): Action failed with error 1626.\r\n"
        );
    }
}

#[test]
fn invalid_log_requests_preserve_existing_contents_and_the_previous_registration() {
    unsafe {
        let root = Temp::new();
        let _mount = scoped_mount_for_test("T:", &root.0);
        let expected = root.0.join("keep.log");
        fs::write(&expected, b"keep").unwrap();
        assert_eq!(automation("a!", r"T:\valid.log".to_owned()), 0);
        let target = to_wide_z(r"T:\keep.log");
        for (mode, attributes) in [
            (0, 0),
            (1 << 31, 0),
            (INFO, 4),
            (PROPERTIES, 0),
            (ON_ERROR, 0),
        ] {
            assert_eq!(
                MsiEnableLogW(mode, target.as_ptr(), attributes),
                ERROR_INVALID_PARAMETER
            );
        }
        assert_eq!(
            automation("?", r"T:\keep.log".to_owned()),
            ERROR_INVALID_PARAMETER
        );
        symlink("keep.log", root.0.join("symlink.log")).unwrap();
        fs::hard_link(&expected, root.0.join("link.log")).unwrap();
        for bad in [
            r"T:\symlink.log",
            r"T:\link.log",
            r"T:\keep.log",
            r"T:\missing\new.log",
            r"T:\..\keep.log",
            r"\\network\share\log",
            r"relative.log",
        ] {
            assert_eq!(MsiEnableLogW(INFO, to_wide_z(bad).as_ptr(), 0), LOG_FAILURE);
        }
        assert_eq!(fs::read(&expected).unwrap(), b"keep");
        let h = session();
        assert_eq!(
            MsiDoActionW(h, to_wide_z("hidden\r\nforged").as_ptr()),
            1626
        );
        assert_eq!(MsiCloseHandle(h), 0);
        assert_eq!(MsiEnableLogA(0, null(), 0), 0);
        assert_eq!(
            fs::read_to_string(root.0.join("valid.log")).unwrap(),
            "Action start: <invalid identifier>.\r\n"
        );
    }
}
