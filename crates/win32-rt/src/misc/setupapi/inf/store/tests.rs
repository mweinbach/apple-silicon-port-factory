use super::*;
use crate::path::tests::scoped_mount_for_test;
use std::ptr::{null, null_mut};

#[test]
fn driver_store_resolves_both_typed_entry_points() {
    let narrow: unsafe extern "win64" fn(
        LPCSTR,
        *const c_void,
        *const c_void,
        u16,
        *const c_void,
        LPSTR,
        *mut u32,
    ) -> HRESULT = DriverStoreFindDriverPackageA;
    let wide: unsafe extern "win64" fn(
        LPCWSTR,
        *const c_void,
        *const c_void,
        u16,
        *const c_void,
        LPWSTR,
        *mut u32,
    ) -> HRESULT = DriverStoreFindDriverPackageW;
    assert_eq!(
        crate::lookup("setupapi.dll", "DriverStoreFindDriverPackageA"),
        Some(narrow as *const ())
    );
    assert_eq!(
        crate::lookup("setupapi.dll", "DriverStoreFindDriverPackageW"),
        Some(wide as *const ())
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn create() -> Self {
        let path = std::env::temp_dir().join(format!(
            "setup-store-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn directory(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn finds_existing_store_inf_by_bytes_and_reports_published_name_size() {
    let fixture = Fixture::create();
    let store = fixture.directory("store");
    let published = fixture.directory("published");
    let source = fixture.directory("source");
    let _store = scoped_mount_for_test(&repository(), &store);
    let _published = scoped_mount_for_test(r"C:\Windows\inf", &published);
    let _src = scoped_mount_for_test(r"P:\StoreSource", &source);
    let body = b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Display\r\n";
    let source_filename = source.join("view.inf");
    fs::write(&source_filename, body).unwrap();
    fs::write(published.join("oem7.inf"), body).unwrap();
    let dir = fixture.directory("store/view.inf_amd64_19a8e6");
    let target = dir.join("view.inf");
    let expected = format!(r"{}\view.inf_amd64_19a8e6\view.inf", repository());
    let wrong = fixture.directory("store/view.inf_x86_19a8e6");
    fs::write(wrong.join("view.inf"), body).unwrap();
    let mut different = *body;
    different[body.len() - 3] = b'X';
    fs::write(&target, different).unwrap();

    unsafe {
        let a = b"P:\\StoreSource\\view.inf\0";
        let w = crate::strings::to_wide_z(r"P:\StoreSource\view.inf");
        let mut buf = [0xccu8; 524];
        let p = buf.as_mut_ptr().add(1);
        let mut words = [0xccu8; 6];
        let n = words.as_mut_ptr().add(1).cast::<u32>();
        n.write_unaligned(260);
        assert_eq!(
            DriverStoreFindDriverPackageA(a.as_ptr(), null(), null(), AMD64, null(), p, n),
            hresult(ERROR_NOT_FOUND)
        );
        assert_eq!((n.read_unaligned(), buf[1], buf[2]), (0, 0, 0xcc));
        fs::write(&target, body).unwrap();
        n.write_unaligned(260);
        assert_eq!(
            DriverStoreFindDriverPackageA(a.as_ptr(), null(), null(), AMD64, null(), p, n),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(p), expected);
        assert_eq!(n.read_unaligned(), expected.len() as u32 + 1);
        buf.fill(0xcc);
        n.write_unaligned(260);
        assert_eq!(
            DriverStoreFindDriverPackageW(w.as_ptr(), null(), null(), AMD64, null(), p.cast(), n),
            S_OK
        );
        let count = expected.encode_utf16().count() as u32 + 1;
        assert_eq!(n.read_unaligned(), count);
        assert_eq!(crate::strings::from_wide(p.cast()), expected);
        assert_eq!(
            (buf[0], buf[1 + count as usize * 2], words[0], words[5]),
            (0xcc, 0xcc, 0xcc, 0xcc)
        );
        for filename in ["oem7.inf", r"C:\Windows\inf\oem7.inf", &expected] {
            let input = crate::strings::to_wide_z(filename);
            buf.fill(0xcc);
            assert_eq!(
                SetupGetInfDriverStoreLocationW(input.as_ptr(), null(), null(), null_mut(), 0, n),
                FALSE
            );
            assert_eq!(
                (crate::teb::last_error(), n.read_unaligned()),
                (ERROR_INSUFFICIENT_BUFFER, count)
            );
            assert_eq!(
                SetupGetInfDriverStoreLocationW(
                    input.as_ptr(),
                    null(),
                    null(),
                    p.cast(),
                    count - 1,
                    n
                ),
                FALSE
            );
            assert_eq!(buf, [0xcc; 524]);
            assert_eq!(
                SetupGetInfDriverStoreLocationW(input.as_ptr(), null(), null(), p.cast(), count, n),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(p.cast()), expected);
        }

        // Matching bytes in two differently named packages do not
        // identify which one was published as oem7.inf.
        let alt = fixture.directory("store/other.inf_1");
        fs::write(alt.join("other.inf"), body).unwrap();
        assert_eq!(find("oem7.inf", true), Err(ERROR_INVALID_DATA));
        assert_eq!(find(r"P:\StoreSource\view.inf", false), Ok(expected));
        let invalid = source.join("invalid.inf");
        fs::write(invalid, b"[Version]\r\nClass=Display").unwrap();
        assert!(find(r"P:\StoreSource\invalid.inf", false).is_err());
    }
}

#[test]
fn published_driver_filter_requires_a_staged_copy_unless_a_path_is_given() {
    let fixture = Fixture::create();
    let store = fixture.directory("store");
    let infs = fixture.directory("infs");
    let _store = scoped_mount_for_test(&repository(), &store);
    let _infs = scoped_mount_for_test(r"C:\Windows\inf", &infs);
    let model = |name| {
        format!(
        "[Version]\nSignature=\"$Windows NT$\"\nClass=Display\n[Manufacturer]\nMaker=Models,NTamd64\n[Models.NTamd64]\n{name}=Install,PCI\\TEST\n[Install]\n"
    )
    };
    let staged = model("Staged");
    let other = model("Absent");
    assert_eq!(staged.len(), other.len());
    fs::write(infs.join("oem90.inf"), &staged).unwrap();
    fs::write(infs.join("oem91.inf"), other).unwrap();
    let dir = fixture.directory("store/view.inf_amd64_aa");
    fs::write(dir.join("view.inf"), staged).unwrap();
    assert!(matches!(
        Catalog::open(None, &|| true),
        Err(driver_scan::ERROR_CANCELLED)
    ));

    unsafe {
        for (flags, path, expected) in [
            (0x8000_0000u32, "", 1u32),
            (0, "", 2),
            (0x8000_0000, r"C:\Windows\inf", 2),
        ] {
            let set = SetupDiCreateDeviceInfoList(GUID_DEVCLASS_DISPLAY.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            let mut params = [0u8; 320];
            let p = params.as_mut_ptr();
            p.cast::<u32>().write_unaligned(320);
            p.add(8).cast::<u32>().write_unaligned(flags);
            params[60..60 + path.len()].copy_from_slice(path.as_bytes());
            assert_eq!(SetupDiSetDeviceInstallParamsA(set, null_mut(), p), TRUE);
            assert_eq!(SetupDiBuildDriverInfoList(set, null_mut(), 1), TRUE);
            let mut info = [0u8; 800];
            let data = info.as_mut_ptr();
            data.cast::<u32>().write_unaligned(800);
            assert_eq!(SetupDiEnumDriverInfoA(set, null_mut(), 1, 0, data), TRUE);
            assert_eq!(crate::strings::from_ansi(data.add(16)), "Staged");
            if expected == 2 {
                assert_eq!(SetupDiEnumDriverInfoA(set, null_mut(), 1, 1, data), TRUE);
                assert_eq!(crate::strings::from_ansi(data.add(16)), "Absent");
            }
            assert_eq!(
                SetupDiEnumDriverInfoA(set, null_mut(), 1, expected, data),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}

#[test]
fn package_arguments_do_not_write_through_invalid_outputs() {
    unsafe {
        let f = b"view.inf\0".as_ptr();
        let mut buf = [0xabu8; 260];
        let out = buf.as_mut_ptr();
        let mut n = 259;
        assert_eq!(
            DriverStoreFindDriverPackageA(f, null(), null(), AMD64, null(), out, &mut n),
            E_INVALIDARG
        );
        assert_eq!(n, 259);
        n = 260;
        assert_eq!(
            DriverStoreFindDriverPackageA(f, null(), null(), 12, null(), out, &mut n),
            E_INVALIDARG
        );
        assert_eq!(
            DriverStoreFindDriverPackageA(f, f.cast(), null(), AMD64, null(), out, &mut n),
            E_INVALIDARG
        );
        assert_eq!(
            DriverStoreFindDriverPackageA(f, null(), null(), AMD64, null(), null_mut(), &mut n),
            E_INVALIDARG
        );
        assert_eq!(
            DriverStoreFindDriverPackageA(f, null(), null(), AMD64, null(), out, null_mut()),
            E_INVALIDARG
        );
        assert_eq!(n, 260);
        assert_eq!(buf, [0xab; 260]);
        assert_eq!(
            SetupGetInfDriverStoreLocationW(null(), null(), null(), null_mut(), 0, &mut n),
            FALSE
        );
        assert_eq!((crate::teb::last_error(), n), (ERROR_INVALID_PARAMETER, 0));
        let w = crate::strings::to_wide_z("view.inf");
        assert_eq!(
            SetupGetInfDriverStoreLocationW(w.as_ptr(), f.cast(), null(), null_mut(), 0, &mut n),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert!(!package_dir("view.inf_arm64_facd", "view.inf"));
        assert!(!package_dir("view.inf_amd64_F\\foo", "view.inf"));
        assert!(!package_dir("view.inf_amd64_", "view.inf"));
        assert!(package_dir("VIEW.INF_1", "view.inf"));
        assert!(package_dir("view_912034", "VIEW.INF"));
        assert_eq!(
            source(r"Q:\Elsewhere\view.inf", true),
            Err(ERROR_FILE_NOT_FOUND)
        );
        assert!(source(r"\\server\share\view.inf", false).is_err());
    }
}

#[test]
fn symlinked_files_and_subdirectories_do_not_redirect_a_store_lookup() {
    let fixture = Fixture::create();
    let store = fixture.directory("store");
    let source = fixture.directory("source");
    let _store = scoped_mount_for_test(&repository(), &store);
    let _src = scoped_mount_for_test(r"P:\StoreLinks", &source);
    let name = source.join("view.inf");
    fs::write(&name, b"[Version]\nSignature=\"$Windows NT$\"\n").unwrap();
    let dir = fixture.directory("store/view.inf_1");
    std::os::unix::fs::symlink(&name, dir.join("view.inf")).unwrap();
    std::os::unix::fs::symlink(&source, store.join("view.inf_2")).unwrap();
    assert_eq!(find(r"P:\StoreLinks\view.inf", false), Err(ERROR_NOT_FOUND));
    assert_eq!(
        find(&format!(r"{}\view.inf_1\view.inf", repository()), true),
        Err(ERROR_ACCESS_DENIED)
    );
    assert_eq!(
        find(&format!(r"{}\view.inf_2\view.inf", repository()), true),
        Err(ERROR_ACCESS_DENIED)
    );
}

#[test]
fn explicit_inf_and_directory_scans_stay_inside_their_guest_mount() {
    let fixture = Fixture::create();
    let root = fixture.directory("scan");
    let valid = fixture.directory("scan/inner");
    let external = fixture.directory("separate");
    let _mount = scoped_mount_for_test(r"P:\ScanLocal", &root);
    let _infs = scoped_mount_for_test(r"C:\Windows\inf", &valid);
    let body = b"[Version]\nSignature=\"$Windows NT$\"\nClass=Display\n[Manufacturer]\nMaker=Models,NTamd64\n[Models.NTamd64]\nDisplay=Install,PCI\\MATCH\n[Install]\n";
    fs::write(valid.join("display.inf"), body).unwrap();
    fs::write(external.join("other.inf"), body).unwrap();
    std::os::unix::fs::symlink(&external, root.join("linked")).unwrap();
    std::os::unix::fs::symlink(external.join("other.inf"), root.join("alias.inf")).unwrap();
    let scan = |path, single| {
        driver_scan::search(path, single, true, false, GUID_DEVCLASS_DISPLAY, || false)
    };
    for path in [r"P:\ScanLocal\inner\display.inf", "display.inf"] {
        let candidates = scan(path, true).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].description, "Display");
    }
    let candidates = scan(r"P:\ScanLocal", false).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].source.path, r"P:\ScanLocal\inner\display.inf");
    assert!(matches!(
        scan(r"P:\ScanLocal\alias.inf", true),
        Err(ERROR_ACCESS_DENIED)
    ));
    assert!(matches!(
        scan(r"P:\ScanLocal\linked\other.inf", true),
        Err(ERROR_ACCESS_DENIED)
    ));
    assert!(scan(r"P:\ScanLocal\linked", false).is_err());
    assert!(matches!(
        driver_scan::search(
            r"P:\ScanLocal",
            false,
            true,
            false,
            GUID_DEVCLASS_DISPLAY,
            || true
        ),
        Err(driver_scan::ERROR_CANCELLED)
    ));
}

#[test]
fn existing_driver_packages_and_oem_copies_require_exact_identity() {
    let fixture = Fixture::create();
    let store = fixture.directory("store");
    let inf = fixture.directory("infs");
    let src = fixture.directory("source");
    let _driver = scoped_mount_for_test(&repository(), &store);
    let _inf = scoped_mount_for_test(r"C:\Windows\inf", &inf);
    let _src = scoped_mount_for_test(r"P:\Source", &src);
    let body = b"[Version]\nSignature=\"$Windows NT$\"\nClass=Ports\n";
    let file = src.join("ports.inf");
    let published = inf.join("oem42.inf");
    let dir = fixture.directory("store/ports.inf_amd64_3210");
    let staged = dir.join("ports.inf");
    fs::write(&file, body).unwrap();
    let name = crate::strings::to_wide_z(r"P:\Source\ports.inf");
    let narrow = b"P:\\Source\\ports.inf\0";
    unsafe {
        let mut result = [0xccu8; 530];
        let p = result.as_mut_ptr().add(1);
        let mut len = 259;
        assert_eq!(
            DriverStoreAddDriverPackageA(narrow.as_ptr(), null(), null(), AMD64, p, &mut len),
            E_INVALIDARG
        );
        assert_eq!(len, 259);
        len = 260;
        assert_eq!(
            DriverStoreAddDriverPackageW(name.as_ptr(), null(), null(), AMD64, p.cast(), &mut len),
            hresult(ERROR_ACCESS_DENIED)
        );
        assert_eq!((len, result[1]), (260, 0xcc));
        assert_eq!(
            SetupCopyOEMInfA(narrow.as_ptr(), null(), 0, 2, p, 260, &mut len, null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_FILE_NOT_FOUND);
        assert_eq!(
            DriverStoreDeleteDriverPackageW(name.as_ptr(), null(), null()),
            hresult(ERROR_FILE_NOT_FOUND)
        );
        assert!(!staged.exists());
        fs::write(&staged, body).unwrap();
        fs::write(&published, body).unwrap();
        assert_eq!(
            DriverStoreAddDriverPackageW(name.as_ptr(), null(), null(), AMD64, p.cast(), &mut len),
            S_OK
        );
        let target = format!(r"{}\ports.inf_amd64_3210\ports.inf", repository());
        assert_eq!(crate::strings::from_wide(p.cast()), target);
        assert_eq!(len, target.len() as u32 + 1);
        result.fill(0xcc);
        let expected = r"C:\Windows\inf\oem42.inf";
        let mut part = p;
        assert_eq!(
            SetupCopyOEMInfA(narrow.as_ptr(), null(), 0, 0, p, 1, &mut len, &mut part),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!((len, part), (expected.len() as u32 + 1, p));
        assert_eq!(result, [0xcc; 530]);
        assert_eq!(
            SetupCopyOEMInfA(narrow.as_ptr(), null(), 0, 8, p, len, &mut len, &mut part),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 80);
        assert_eq!(crate::strings::from_ansi(p), expected);
        assert_eq!(crate::strings::from_ansi(part), "oem42.inf");
        assert_eq!(
            SetupCopyOEMInfW(
                name.as_ptr(),
                null(),
                0,
                2,
                null_mut(),
                0,
                &mut len,
                null_mut()
            ),
            TRUE
        );
        assert_eq!(len, expected.len() as u32 + 1);
        assert_eq!(SetupUninstallOEMInfA(part, 0, null()), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_ACCESS_DENIED);
        assert_eq!(
            DriverStoreDeleteDriverPackageA(narrow.as_ptr(), null(), null()),
            hresult(ERROR_ACCESS_DENIED)
        );
        for path in [&file, &published, &staged] {
            assert_eq!(fs::read(path).unwrap(), body);
        }
        fs::write(
            &file,
            b"[Version]\nSignature=\"$Windows NT$\"\nCatalogFile=missing.cat\n",
        )
        .unwrap();
        assert_eq!(
            SetupCopyOEMInfW(
                name.as_ptr(),
                null(),
                0,
                0,
                null_mut(),
                0,
                &mut len,
                null_mut()
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0xe000_022f);
        assert_eq!(fs::read(&published).unwrap(), body);
    }
}
