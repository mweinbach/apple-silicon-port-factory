//! Common-control DLL resolution and headless integration tests. The stream
//! fixtures live with their IStream callbacks in streams.rs.

use super::*;
use crate::misc::{comctl32_v6 as v6, uxtheme};
use crate::strings::to_wide_z;
use crate::types::{FALSE, HWND, TRUE};
use crate::user32::{self, class, misc, window, wm, ws, RECT};
use std::ptr::{null, null_mut};

#[test]
fn common_controls_resolve_by_name_and_fixed_ordinal() {
    let dll = "COMCTL32.DLL";
    let module = crate::find_builtin(dll).unwrap();
    assert_eq!(module.name, "comctl32.dll");
    assert!(module.ordinals.windows(2).all(|p| p[0].0 < p[1].0));
    for &(ordinal, name) in module.ordinals {
        if module.is_ordinal_only(name) {
            assert!(crate::lookup(dll, name).is_none(), "{name}");
            let target = module.exports.iter().find(|export| export.name == name).unwrap().ptr.0;
            assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(target), "{name}");
            continue;
        }
        let target = crate::lookup(dll, name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(target), "{name}");
    }
    for (ordinal, ptr) in [
        (9, DPA_LoadStream as *const ()),
        (10, DPA_SaveStream as *const ()),
        (17, InitCommonControls as *const ()),
        (320, v6::DSA_Create as *const ()),
        (327, v6::DSA_DeleteAllItems as *const ()),
        (328, v6::DPA_Create as *const ()),
        (335, v6::DPA_SetPtr as *const ()),
        (340, v6::DPA_CreateEx as *const ()),
        (344, v6::TaskDialog as *const ()),
        (345, uxtheme::TaskDialogIndirect as *const ()),
        (358, crate::misc::shlwapi::StrChrW as *const ()),
        (385, v6::DPA_EnumCallback as *const ()),
        (410, uxtheme::SetWindowSubclass as *const ()),
        (411, uxtheme::GetWindowSubclass as *const ()),
        (412, uxtheme::RemoveWindowSubclass as *const ()),
        (413, uxtheme::DefSubclassProc as *const ()),
        (415, misc::DrawTextW as *const ()),
        (416, misc::DrawTextExW as *const ()),
        (417, crate::misc::gdi32::ExtTextOutW as *const ()),
        (418, crate::misc::gdi32::GetCharWidthW as *const ()),
        (421, crate::misc::gdi32::TextOutW as *const ()),
    ] {
        assert_eq!(crate::lookup_ordinal(dll, ordinal), Some(ptr), "#{ordinal}");
    }
    for (name, ptr) in [
        ("InitCommonControlsEx", InitCommonControlsEx as *const ()),
        ("ImageList_Create", v6::ImageList_Create as *const ()),
        ("ImageList_LoadImage", ImageList_LoadImageA as *const ()),
        (
            "CreatePropertySheetPage",
            CreatePropertySheetPageA as *const (),
        ),
        ("CreateStatusWindow", CreateStatusWindowA as *const ()),
        ("DrawStatusText", DrawStatusTextA as *const ()),
        ("PropertySheet", PropertySheetA as *const ()),
        ("_TrackMouseEvent", uxtheme::_TrackMouseEvent as *const ()),
    ] {
        assert_eq!(crate::lookup(dll, name), Some(ptr), "{name}");
    }
    for name in [
        "OpenThemeData",
        "IsAppThemed",
        "LoadIconMetric",
        "DSA_Clone",
    ] {
        assert!(crate::lookup(dll, name).is_none(), "{name}");
    }
    // Both Wine versions expose these slots without a public name.
    for library in [dll, "comctl32_v6.dll"] {
        for (slot, private) in [
            (163, "CreatePage"),
            (164, "CreateProxyPage"),
            (383, "DoReaderMode"),
            (389, "SHGetProcessDword"),
        ] {
            assert!(crate::lookup_ordinal(library, slot).is_some(), "{library} #{slot}");
            assert!(crate::lookup(library, private).is_none(), "{library} {private}");
            assert!(crate::lookup(library, &format!("#{slot}")).is_none(), "{library} #{slot}");
        }
    }
    for ordinal in [12, 380, 381] {
        assert!(crate::lookup_ordinal(dll, ordinal).is_none(), "#{ordinal}");
    }
}

#[test]
fn version_and_initialization_use_v5_layout_and_class_names() {
    let _serial = user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut buf = [0x7au8; 34];
        let raw = buf.as_mut_ptr().add(1);
        assert_eq!(DllGetVersion(null_mut()), E_INVALIDARG);
        raw.cast::<u32>().write_unaligned(24);
        assert_eq!(DllGetVersion(raw), E_INVALIDARG);
        assert!(buf[5..].iter().all(|&b| b == 0x7a));
        for size in [20u32, 32] {
            raw.cast::<u32>().write_unaligned(size);
            assert_eq!(DllGetVersion(raw), S_OK);
            assert_eq!(
                raw.cast::<[u32; 5]>().read_unaligned(),
                [size, 5, 81, 4704, 2]
            );
            assert_eq!(buf[size as usize + 1], 0x7a);
        }
        assert_eq!(raw.add(20).cast::<u32>().read_unaligned(), 0);
        assert_eq!(
            raw.add(24).cast::<u64>().read_unaligned(),
            0x0005_0051_1260_044c
        );
        let old = GetMUILanguage();
        InitMUILanguage(0x407);
        assert_eq!(GetMUILanguage(), 0x407);
        InitMUILanguage(old);

        assert_eq!(InitCommonControlsEx(null()), FALSE);
        raw.cast::<[u32; 2]>().write_unaligned([12, 0]);
        assert_eq!(InitCommonControlsEx(raw), FALSE);
        raw.cast::<[u32; 2]>().write_unaligned([8, u32::MAX]);
        assert_eq!(InitCommonControlsEx(raw), TRUE);
        InitCommonControls();
        for name in ["SysListView32", "ToolbarWindow32", "msctls_statusbar32"] {
            assert!(class::find(&class::ClassName::Name(name.into())).is_some());
        }
        for name in ["SysLink", "Button", "UnnamedControl"] {
            assert_eq!(RegisterClassNameW(to_wide_z(name).as_ptr()), 0);
        }
        for (i, ch) in to_wide_z("sYsLiStViEw32").into_iter().enumerate() {
            raw.cast::<u16>().add(i).write_unaligned(ch);
        }
        assert_eq!(RegisterClassNameW(raw.cast()), 1);
        assert_eq!(RegisterClassNameW(null()), 0);
    }
}

#[test]
fn common_control_objects_preserve_identity_across_both_dlls() {
    unsafe {
        let array = DPA_Create(4);
        let mut value = 0xcafebabeu32;
        let item = std::ptr::addr_of_mut!(value).cast();
        assert_eq!(DPA_InsertPtr(array, i32::MAX, item), 0);
        assert_eq!(v6::DPA_GetPtr(array, 0), item);
        assert_eq!(v6::DPA_DeletePtr(array, 0), item);
        assert!(DPA_GetPtr(array, 0).is_null());
        assert_eq!(DPA_Destroy(array), TRUE);

        let structs = DSA_Create(4, 2);
        let mut unaligned = [0x61u8; 6];
        let dst = unaligned.as_mut_ptr().add(1);
        dst.cast::<u32>().write_unaligned(value);
        assert_eq!(v6::DSA_InsertItem(structs, i32::MAX, dst), 0);
        dst.cast::<u32>().write_unaligned(0);
        assert_eq!(DSA_GetItem(structs, 0, dst), TRUE);
        assert_eq!(dst.cast::<u32>().read_unaligned(), value);
        assert_eq!(DSA_GetItem(structs, 1, dst), FALSE);
        assert_eq!((unaligned[0], unaligned[5]), (0x61, 0x61));
        assert_eq!(DSA_Destroy(structs), TRUE);

        assert!(ImageList_Create(0, 9, 0, 1, 1).is_null());
        let list = ImageList_Create(11, 9, 0, 1, 1);
        assert!(!list.is_null());
        assert_eq!(ImageList_SetImageCount(list, 2), TRUE);
        assert_eq!(v6::ImageList_GetImageCount(list), 2);
        let mut raw = [0x81u8; 18];
        let rect = raw.as_mut_ptr().add(1).cast::<RECT>();
        assert_eq!(ImageList_GetImageRect(list, 1, rect), TRUE);
        assert_eq!(rect.read_unaligned(), RECT::new(0, 0, 11, 9));
        assert_eq!(ImageList_GetImageRect(list, 2, rect), FALSE);
        assert_eq!(v6::ImageList_Remove(list, 0), TRUE);
        assert_eq!(ImageList_GetImageCount(list), 1);
        assert_eq!(ImageList_Destroy(list), TRUE);
    }
}

static STATUS: std::sync::Mutex<Vec<(u32, usize)>> = std::sync::Mutex::new(Vec::new());

unsafe extern "win64" fn control_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        0x004e => {
            let hdr = (lp as *const v6::NmHdr).read_unaligned();
            if wp != hdr.id_from as u32 as usize {
                return -1;
            }
            hdr.code as isize
        }
        0x00d0 => lp,
        msg if msg == wm::USER + 9 || msg == wm::USER + 11 => {
            STATUS.lock().unwrap().push((msg, wp));
            0
        }
        _ => user32::defproc::DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[test]
fn notifications_menu_visibility_and_path_editing_use_window_messages() {
    let _serial = user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let class_name = to_wide_z("Comctl32NotifyTestWindow");
        let wc = class::WNDCLASS {
            style: 0,
            wndproc: user32::register_typed_host_wndproc(control_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: class_name.as_ptr() as usize,
        };
        assert_ne!(class::RegisterClassW(&wc), 0);
        let parent = window::CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            100,
            80,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        let child = window::CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            ws::CHILD | ws::VISIBLE,
            0,
            0,
            100,
            16,
            parent,
            42,
            null_mut(),
            null_mut(),
        );
        assert!(!parent.is_null() && !child.is_null());

        let mut bytes = [0xa5u8; 26];
        let header = bytes.as_mut_ptr().add(1).cast::<v6::NmHdr>();
        assert_eq!(SendNotify(null_mut(), child, 0x71, header), 0);
        assert_eq!(bytes, [0xa5; 26]);
        assert_eq!(
            SendNotifyEx(null_mut(), child, 0x72, header, u32::MAX),
            0x72
        );
        let filled = header.read_unaligned();
        assert_eq!(filled.hwnd_from, child);
        assert_eq!(filled.id_from, 42);
        assert_eq!(filled.code, 0x72);
        assert_eq!(&bytes[21..], &[0xa5; 5]);
        let snapshot = bytes;
        assert_eq!(SendNotify(parent, usize::MAX as HWND, 0x91, header), 0x72);
        assert_eq!(bytes, snapshot);
        assert_eq!(SendNotify(parent, child, 0x75, null_mut()), 0x75);

        let menu = misc::CreateMenu();
        assert_eq!(
            misc::AppendMenuW(menu, 8, 55, to_wide_z("Toolbar").as_ptr()),
            TRUE
        );
        let mut pairs = [0u8; 21];
        let info = pairs.as_mut_ptr().add(1).cast::<i32>();
        info.cast::<[i32; 5]>()
            .write_unaligned([menu as i32, menu as i32, 55, 42, 0]);
        let mut rect = RECT::default();
        GetEffectiveClientRect(parent, &mut rect, info);
        assert_eq!(rect, RECT::new(0, 16, 100, 80));
        assert_eq!(ShowHideMenuCtl(parent, 55, info), TRUE);
        assert_eq!(misc::GetMenuState(menu, 55, 0) & 8, 0);
        GetEffectiveClientRect(parent, &mut rect, info);
        assert_eq!(rect, RECT::new(0, 0, 100, 80));
        assert_eq!(ShowHideMenuCtl(parent, 55, info), TRUE);
        assert_eq!(misc::GetMenuState(menu, 55, 0) & 8, 8);
        assert_eq!(ShowHideMenuCtl(parent, 99, info), FALSE);
        assert_eq!(misc::DestroyMenu(menu), TRUE);

        STATUS.lock().unwrap().clear();
        MenuHelp(0x011f, 55, 1, 0, null_mut(), child, null());
        MenuHelp(0x011f, 0xffff_0000, 0, 0, null_mut(), child, null());
        assert_eq!(
            *STATUS.lock().unwrap(),
            [(wm::USER + 11, 0x1ff), (wm::USER + 9, 1), (wm::USER + 9, 0)]
        );
        let proc = SetPathWordBreakProc(child, TRUE) as usize;
        assert_ne!(proc, 0);
        let text = to_wide_z("C:\\temp\\helper.txt");
        let word = |at, op| {
            crate::call_guest8(
                proc,
                text.as_ptr() as u64,
                at,
                (text.len() - 1) as u64,
                op,
                0,
                0,
                0,
                0,
            ) as i32
        };
        assert_eq!(word(11, 0), 7);
        assert_eq!(word(11, 1), 14);
        assert_eq!(word(14, 2), 1);
        assert_eq!(word(11, 2), 0);
        assert_eq!(SetPathWordBreakProc(child, FALSE), 0);
        assert_eq!(window::DestroyWindow(parent), TRUE);
        assert_eq!(
            class::UnregisterClassW(class_name.as_ptr(), null_mut()),
            TRUE
        );
    })
    .join()
    .unwrap();
}

#[cfg(target_arch = "aarch64")]
#[test]
fn both_dlls_read_independent_win64_stack_slots_for_long_exports() {
    use crate::misc::gdi32;
    use crate::user32::message::SendMessageW;
    type Entry<T> = unsafe extern "C" fn(
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        f64,
        f64,
        f64,
        f64,
    ) -> T;
    // Adjacent stack DWORDs would consume these high halves on Darwin without
    // a bridge. Always exercise the exported address, including the v6 alias.
    const HIGH: u64 = 0x7654_3210_0000_0000;
    let _serial = user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let parent = window::CreateWindowExW(
            0,
            to_wide_z("Static").as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            150,
            80,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!parent.is_null());
        let buddy = window::CreateWindowExW(
            0,
            to_wide_z("Edit").as_ptr(),
            null(),
            ws::CHILD,
            0,
            0,
            100,
            16,
            parent,
            41,
            null_mut(),
            null_mut(),
        );
        assert!(!buddy.is_null());

        let bitmap = gdi32::CreateCompatibleBitmap(0, 26, 11);
        let mut button = [0u8; 33];
        let input = button.as_mut_ptr().add(1);
        input.add(4).cast::<i32>().write_unaligned(913);
        input.add(8).write(4);
        input
            .add(16)
            .cast::<usize>()
            .write_unaligned(0xfedc_ba98_7654_3210usize);
        let image = ImageList_Create(2, 1, 0x20, 1, 1);
        let source = gdi32::CreateCompatibleBitmap(0, 2, 1);
        let red = [0u8, 0, 255, 255, 0, 0, 255, 255];
        assert_eq!(gdi32::SetBitmapBits(source, 8, red.as_ptr()), 8);
        assert_eq!(ImageList_Add(image, source, 0), 0);
        let dc = gdi32::CreateCompatibleDC(0);
        let target = gdi32::CreateCompatibleBitmap(dc, 2, 1);
        let old = gdi32::SelectObject(dc, target);

        for dll in ["comctl32.dll", "comctl32_v6.dll"] {
            let spin: Entry<HWND> = std::mem::transmute(crate::lookup_ordinal(dll, 16).unwrap());
            let toolbar: Entry<HWND> =
                std::mem::transmute(crate::lookup(dll, "CreateToolbarEx").unwrap());
            let draw: Entry<i32> =
                std::mem::transmute(crate::lookup(dll, "ImageList_DrawEx").unwrap());
            let control = spin(
                (ws::CHILD | 2) as u64,
                1,
                2,
                15,
                23,
                parent as u64,
                42,
                0,
                buddy as u64,
                HIGH | 101,
                HIGH | (-6i32 as u32 as u64),
                HIGH | 71,
                0,
                0,
                0,
                0,
                0.0,
                0.0,
                0.0,
                0.0,
            );
            assert!(!control.is_null());
            assert_eq!(SendMessageW(control, wm::USER + 106, 0, 0), buddy as isize);
            assert_eq!(
                SendMessageW(control, wm::USER + 102, 0, 0) as u32,
                0xfffa_0065
            );
            let mut state = [0x71u8; 13];
            let min = state.as_mut_ptr().add(1).cast::<i32>();
            SendMessageW(control, wm::USER + 112, min as usize, min.add(1) as isize);
            assert_eq!(
                (min.read_unaligned(), min.add(1).read_unaligned()),
                (-6, 101)
            );
            assert_eq!(
                SendMessageW(control, wm::USER + 114, 0, min.add(2) as isize),
                71
            );
            assert_eq!(min.add(2).read_unaligned(), FALSE);
            assert_eq!(SendMessageW(control, wm::USER + 113, 0, -50), 71);
            assert_eq!(SendMessageW(control, wm::USER + 114, 0, 0), -6);
            assert_eq!(window::DestroyWindow(control), TRUE);

            let bar = toolbar(
                parent as u64,
                0,
                43,
                2,
                0,
                bitmap as u64,
                input as u64,
                1,
                HIGH | 13,
                HIGH | 11,
                HIGH | 5,
                HIGH | 5,
                HIGH | 32,
                0,
                0,
                0,
                0.0,
                0.0,
                0.0,
                0.0,
            );
            assert!(!bar.is_null());
            assert_eq!(SendMessageW(bar, wm::USER + 24, 0, 0), 1);
            assert_eq!(SendMessageW(bar, wm::USER + 25, 913, 0), 0);
            assert_eq!(SendMessageW(bar, wm::USER + 58, 0, 0), (17 << 16) | 20);
            let images = SendMessageW(bar, wm::USER + 49, 0, 0) as *mut std::ffi::c_void;
            assert_eq!(ImageList_GetImageCount(images), 2);
            let mut copy = [0xffu8; 33];
            assert_eq!(
                SendMessageW(bar, wm::USER + 23, 0, copy.as_mut_ptr().add(1) as isize),
                1
            );
            assert_eq!(&copy[1..], &button[1..]);
            assert_eq!(window::DestroyWindow(bar), TRUE);

            gdi32::SetPixel(dc, 0, 0, 0);
            assert_eq!(
                draw(
                    image as u64,
                    0,
                    dc as u64,
                    0,
                    0,
                    2,
                    1,
                    0xffff_ffff,
                    HIGH | 0x00ff00,
                    HIGH | 4,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.0,
                    0.0,
                    0.0,
                    0.0
                ),
                TRUE
            );
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x007f7f, "{dll}");
            assert_eq!(
                draw(
                    image as u64,
                    0,
                    0,
                    0,
                    0,
                    2,
                    1,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.0,
                    0.0,
                    0.0,
                    0.0
                ),
                FALSE
            );
        }
        gdi32::SelectObject(dc, old);
        gdi32::DeleteDC(dc);
        for handle in [bitmap, source, target] {
            gdi32::DeleteObject(handle);
        }
        assert_eq!(ImageList_Destroy(image), TRUE);
        assert_eq!(window::DestroyWindow(parent), TRUE);
    })
    .join()
    .unwrap();
}
