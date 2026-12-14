use super::*;

#[test]
fn provider_paths_and_layout_ids_stay_in_the_virtual_system_directory() {
    let expected = format!(r"{}\imefixture.ime", crate::kernel32::sysinfo::SYSTEM_DIR);
    assert_eq!(provider_path("imefixture.ime"), Some(expected.clone()));
    assert_eq!(
        provider_path("c:/windows/system32/imefixture.ime"),
        Some(expected)
    );
    for invalid in [
        "imefixture",
        "",
        "file.exe",
        "CON.dll",
        "aux.second.ime",
        "lpt9.dll",
        "COM1.ime",
        r"..\imefixture.dll",
        r"\\share\file.ime",
        r"D:\Windows\system32\file.ime",
        r"C:\Windows\system32\..\file.ime",
        "file.dll:alt.ime",
        "file.\0ime",
        ".dll",
        "file *.dll",
    ] {
        assert!(provider_path(invalid).is_none(), "{invalid}");
    }
    assert_eq!(key(0xffff_ffff_e001_0411), Some(0xe001_0411));
    assert_eq!(key(0x0000_0001_e001_0411), None);
    assert_eq!(key(0), None);
}

#[test]
fn loaded_ime_information_uses_driver_capabilities() {
    let provider = Provider {
        module: 1,
        entry: [0; 16],
        ui_class: [0; 16],
        info: [10, 0x90000, 5, 6, 7, 8, 9],
    };
    assert!(provider.wide());
    assert_eq!(provider.property(4), 0x90000);
    assert_eq!(provider.property(24), 9);
    assert_eq!(provider.property(16), 7);
    assert_eq!(provider.property(0), 0);
    assert_eq!(provider.property(0xffff_fffc), 0x40000);
}

#[test]
fn external_ime_apis_have_typed_entries_and_fail_without_registered_provider() {
    unsafe {
        let _: unsafe extern "win64" fn(LPCSTR, LPCSTR) -> usize = ImmInstallIMEA;
        let _: unsafe extern "win64" fn(LPCWSTR, LPCWSTR) -> usize = ImmInstallIMEW;
        let _: unsafe extern "win64" fn(usize) -> BOOL = ImmLoadIME;
        let _: unsafe extern "win64" fn(usize, HWND, u32, *mut u8) -> BOOL = ImmConfigureIMEW;
        let _: unsafe extern "win64" fn(usize, usize, u32, *mut u8) -> isize = ImmEscapeW;
        let _: unsafe extern "win64" fn(usize, usize, LPCSTR, *mut u8, u32, u32) -> u32 =
            ImmGetConversionListA;
        let _: unsafe extern "win64" fn(usize, usize, LPCWSTR, u32, LPCWSTR, usize) -> u32 =
            ImmEnumRegisterWordW;
        let _: unsafe extern "win64" fn(usize, u32, u32, *mut u8, *mut u8, u32) -> u32 =
            ImmGetImeMenuItemsW;
        let _: unsafe extern "win64" fn(HWND, usize, u32, isize, u32) -> BOOL = ImmProcessKey;
        let _: unsafe extern "win64" fn(HWND, u32, usize, isize) -> BOOL = ImmTranslateMessage;
        for (name, address) in [
            ("ImmActivateLayout", ImmActivateLayout as *const ()),
            ("ImmProcessKey", ImmProcessKey as *const ()),
            ("ImmTranslateMessage", ImmTranslateMessage as *const ()),
            ("ImmGetImeMenuItemsA", ImmGetImeMenuItemsA as *const ()),
            ("ImmGetImeMenuItemsW", ImmGetImeMenuItemsW as *const ()),
            ("ImmInstallIMEA", ImmInstallIMEA as *const ()),
            ("ImmInstallIMEW", ImmInstallIMEW as *const ()),
            ("ImmLoadIME", ImmLoadIME as *const ()),
            ("ImmFreeLayout", ImmFreeLayout as *const ()),
            ("ImmConfigureIMEA", ImmConfigureIMEA as *const ()),
            ("ImmConfigureIMEW", ImmConfigureIMEW as *const ()),
            ("ImmEscapeA", ImmEscapeA as *const ()),
            ("ImmEscapeW", ImmEscapeW as *const ()),
            ("ImmRegisterWordW", ImmRegisterWordW as *const ()),
            ("ImmRegisterWordA", ImmRegisterWordA as *const ()),
            ("ImmUnregisterWordW", ImmUnregisterWordW as *const ()),
            ("ImmUnregisterWordA", ImmUnregisterWordA as *const ()),
            (
                "ImmGetRegisterWordStyleW",
                ImmGetRegisterWordStyleW as *const (),
            ),
            (
                "ImmGetRegisterWordStyleA",
                ImmGetRegisterWordStyleA as *const (),
            ),
            ("ImmGetConversionListW", ImmGetConversionListW as *const ()),
            ("ImmGetConversionListA", ImmGetConversionListA as *const ()),
            ("ImmEnumRegisterWordW", ImmEnumRegisterWordW as *const ()),
            ("ImmEnumRegisterWordA", ImmEnumRegisterWordA as *const ()),
        ] {
            assert_eq!(crate::lookup("imm32.dll", name), Some(address), "{name}");
        }
        assert_eq!(ImmLoadIME(0), FALSE);
        assert_eq!(ImmFreeLayout(0), FALSE);
        let mut sentinel = [0xadu8; 96];
        assert_eq!(
            ImmGetRegisterWordStyleA(0, 2, sentinel.as_mut_ptr().add(1)),
            0
        );
        assert_eq!(
            ImmGetRegisterWordStyleA(0, u32::MAX, sentinel.as_mut_ptr().add(1)),
            0
        );
        assert_eq!(
            ImmGetConversionListA(0, 0, c"x".as_ptr().cast(), sentinel.as_mut_ptr(), 96, 1),
            0
        );
        assert_eq!(ImmEscapeW(0, 0, 3, sentinel.as_mut_ptr()), 0);
        assert_eq!(
            ImmConfigureIMEA(0, ptr::null_mut(), 2, ptr::null_mut()),
            FALSE
        );
        assert_eq!(
            ImmEnumRegisterWordW(0, 0, ptr::null(), 0, ptr::null(), 0),
            0
        );
        assert_eq!(sentinel, [0xad; 96]);
    }
}
