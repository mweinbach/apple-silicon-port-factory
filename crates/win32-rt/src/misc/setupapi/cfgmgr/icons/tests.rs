use super::*;
use std::ptr::null;

#[test]
fn predefined_bitmap_indices_and_absent_class_results_use_unaligned_integers() {
    unsafe {
        let get: unsafe extern "win64" fn(*const u8, *mut i32) -> BOOL = SetupDiGetClassBitmapIndex;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupDiGetClassBitmapIndex"),
            Some(get as *const ())
        );
        let mut class = [0xccu8; 18];
        let guid = class.as_mut_ptr().add(1);
        guid.cast::<Class>().write_unaligned(GUID_DEVCLASS_DISPLAY);
        let mut bytes = [0xccu8; 6];
        let value = bytes.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(get(guid, value), TRUE);
        assert_eq!(value.read_unaligned(), 2);
        assert_eq!(SetupDiLoadClassIcon(guid, null_mut(), value), TRUE);
        assert_eq!(value.read_unaligned(), 2);
        assert_eq!(get(null(), value), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_NO_DEVICE_ICON);
        assert_eq!(value.read_unaligned(), UNKNOWN_INDEX);
        guid.add(5).write(guid.add(5).read() ^ 1);
        assert_eq!(get(guid, value), FALSE);
        assert_eq!(value.read_unaligned(), UNKNOWN_INDEX);
        assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
        assert_eq!(get(guid, null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(SetupDiLoadClassIcon(guid, null_mut(), null_mut()), FALSE);
    }
}

#[test]
fn icon_specifiers_resolve_only_local_guest_resources() {
    let source = Resource::parse(r#""%SystemRoot%\System32\some,thing.dll", -23"#).unwrap();
    assert_eq!(source.file, r"C:\Windows\System32\some,thing.dll");
    assert_eq!(source.index, -23);
    assert!(Resource::parse(r"%WINDIR%\icons\mini.ico,0").is_some());
    assert!(Resource::new("installer.dll", -7, true)
        .unwrap()
        .file
        .eq_ignore_ascii_case(r"C:\Windows\system32\installer.dll"));
    for invalid in [
        r"C:\dir\..\file.dll,1",
        r"\\server\share\file.dll,3",
        r"%OTHER%\file.dll,8",
        r"file.dll,1",
        r"C:\file.dll",
        r"C:\file.dll,NaN",
        r"C:\file.dll,-2147483648",
    ] {
        assert!(Resource::parse(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn class_image_list_owns_copies_and_checks_the_handle_cookie_pair() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut bytes = [0xccu8; 26];
        let data = bytes.as_mut_ptr().add(1);
        assert_eq!(SetupDiGetClassImageList(data), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
        data.cast::<u32>().write_unaligned(LIST_SIZE);
        assert_eq!(
            SetupDiGetClassImageListExA(data, b"remote\0".as_ptr(), null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 50);
        assert_eq!(
            SetupDiGetClassImageListExW(data, null(), data.cast()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert!(matches!(
            ClassImages::build(CLASSES.to_vec(), |_| None),
            Err(ERROR_NO_DEVICE_ICON)
        ));

        let list = ClassImages::build(CLASSES.to_vec(), |guid| {
            let id = if guid == UNKNOWN {
                -2
            } else if guid == GUID_DEVCLASS_DISPLAY {
                -7
            } else {
                return None;
            };
            Resource::new("shell32.dll", id, true)?
                .extract(true)
                .map(Arc::new)
        })
        .unwrap();
        list.publish(data);
        let handle = data.add(8).cast::<HANDLE>().read_unaligned();
        assert_eq!(images::ImageList_GetImageCount(handle), 2);
        let mut index = [0xccu8; 6];
        let out = index.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(
            SetupDiGetClassImageIndex(data, GUID_DEVCLASS_DISPLAY.as_ptr(), out),
            TRUE
        );
        assert_eq!(out.read_unaligned(), 1);
        assert_eq!(
            SetupDiGetClassImageIndex(data, GUID_HIDCLASS.as_ptr(), out),
            TRUE
        );
        assert_eq!(out.read_unaligned(), 0);
        assert_eq!((index[0], index[5]), (0xcc, 0xcc));
        let mut invalid = bytes;
        let invalid = invalid.as_mut_ptr().add(1);
        invalid.add(8).cast::<HANDLE>().write_unaligned(null_mut());
        assert_eq!(SetupDiDestroyClassImageList(invalid), FALSE);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        assert_eq!(images::ImageList_GetImageCount(handle), 2);
        let stale = bytes;
        assert_eq!(SetupDiDestroyClassImageList(data), TRUE);
        assert_eq!(data.add(8).cast::<usize>().read_unaligned(), 0);
        assert_eq!(data.add(16).cast::<usize>().read_unaligned(), 0);
        assert_eq!(
            SetupDiGetClassImageIndex(stale.as_ptr().add(1), UNKNOWN.as_ptr(), out),
            FALSE
        );
        assert_eq!(SetupDiDestroyClassImageList(data), FALSE);
        assert_eq!((bytes[0], bytes[25]), (0xcc, 0xcc));
    }
}

#[test]
fn miniature_cache_reuses_images_and_preserves_slots_when_the_source_changes() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cache = MiniCache::default();
    let source = |id| Resource::new("shell32.dll", id, true).unwrap();
    let (display, _) = cache.get(GUID_DEVCLASS_DISPLAY, source(-7)).unwrap();
    assert_eq!(display, 2);
    let (index, icon) = cache.get(GUID_HIDCLASS, source(-2)).unwrap();
    let (again, copy) = cache.get(GUID_HIDCLASS, source(-2)).unwrap();
    assert_eq!(index, again);
    assert!(index > UNKNOWN_INDEX);
    assert!(Arc::ptr_eq(&icon, &copy));
    let old = Arc::downgrade(&icon);
    drop(icon);
    let (reused, replacement) = cache.get(GUID_HIDCLASS, source(-8)).unwrap();
    assert_eq!(reused, index);
    assert!(!Arc::ptr_eq(&copy, &replacement));
    assert!(old.upgrade().is_some());
    drop(copy);
    assert!(old.upgrade().is_none());
}

#[test]
fn mini_icon_uses_indirect_rect_and_draws_to_a_guest_bitmap() {
    use crate::misc::gdi32 as gdi;
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cache = MiniCache::default();
    let (index, _) = cache
        .get(
            GUID_DEVCLASS_DISPLAY,
            Resource::new("shell32.dll", -7, true).unwrap(),
        )
        .unwrap();
    unsafe {
        let dc = gdi::CreateCompatibleDC(0);
        let surface = gdi::CreateBitmap(16, 16, 1, 32, [0u8; 1024].as_ptr());
        let old = gdi::SelectObject(dc, surface);
        let mut bytes = [0xccu8; 18];
        let rect = bytes.as_mut_ptr().add(1);
        rect.cast::<[i32; 4]>().write_unaligned([1, 1, 13, 15]);
        assert_eq!(draw_mini(&cache, dc, rect, index, 4), Ok(12));
        assert_eq!(gdi::GetPixel(dc, 0, 0), 0);
        assert!((1..15).any(|y| (1..13).any(|x| gdi::GetPixel(dc, x, y) != 0)));
        assert_eq!(draw_mini(&cache, dc, rect, index, 5), Ok(12));
        assert_eq!(SetupDiDrawMiniIcon(dc, rect, index, 0x8), 0);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);
        assert_eq!((bytes[0], bytes[17]), (0xcc, 0xcc));
        gdi::SelectObject(dc, old);
        assert_eq!(gdi::DeleteObject(surface), TRUE);
        assert_eq!(gdi::DeleteDC(dc), TRUE);
    }
}
