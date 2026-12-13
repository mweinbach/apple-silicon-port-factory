//! Receiver-side conversion checks. Route through actual WNDPROC aliases.
use super::*;

const WM_MDICREATE: u32 = 0x0220;
const LB_ADDSTRING: u32 = 0x0180;
const CB_FINDSTRING: u32 = 0x014c;
const OPAQUE: LPARAM = -0x1234;

unsafe extern "win64" fn ansi(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        wm::EM_GETLINE => {
            let capacity = (l as *const u16).read_unaligned() as usize;
            let line = "界é";
            if w != 1 || capacity < 3 {
                return -1;
            }
            let n = if capacity >= line.len() {
                line.len()
            } else {
                3
            };
            std::ptr::copy_nonoverlapping(line.as_ptr(), l as *mut u8, n);
            n as LRESULT
        }
        wm::GETDLGCODE => {
            let p = l as *mut MSG;
            let copy = p.read_unaligned();
            p.write_unaligned(MSG::default());
            copy.wparam as LRESULT
        }
        WM_MDICREATE => {
            let copy = (l as *const controls::MdiCreate).read_unaligned();
            let param = ((l + 48) as *const LPARAM).read_unaligned();
            if copy.class == 0x4321
                && guest::text(copy.title as *const u8, true, 64).as_deref() == Some("組合")
            {
                param
            } else {
                -1
            }
        }
        LB_ADDSTRING | CB_FINDSTRING if l == OPAQUE => OPAQUE,
        LB_ADDSTRING | CB_FINDSTRING => {
            if guest::text(l as *const u8, true, 64).as_deref() == Some("組合") {
                7
            } else {
                -1
            }
        }
        _ => defproc::DefWindowProcA(h, m, w, l),
    }
}

unsafe extern "win64" fn wide(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        wm::EM_GETLINE => {
            let p = l as *mut u16;
            if w != 1 || p.read_unaligned() < 2 {
                return -1;
            }
            p.write_unaligned(0x754c);
            p.add(1).write_unaligned(0x00e9);
            2
        }
        wm::GETDLGCODE => (l as *const MSG).read_unaligned().wparam as LRESULT,
        WM_MDICREATE => {
            let copy = (l as *const controls::MdiCreate).read_unaligned();
            if copy.title == 0x4321
                && guest::text(copy.class as *const u8, false, 64).as_deref() == Some("組合")
            {
                8
            } else {
                -1
            }
        }
        LB_ADDSTRING | CB_FINDSTRING => {
            if guest::text(l as *const u8, false, 64).as_deref() == Some("組合") {
                7
            } else {
                -1
            }
        }
        _ => defproc::DefWindowProcW(h, m, w, l),
    }
}

#[test]
fn edit_lines_and_dialog_codes_translate_without_overwriting_caller_buffers() {
    with_windows("EncodingLineSlots", |_, h| unsafe {
        SetWindowLongPtrA(h, GWLP_WNDPROC, register_typed_host_wndproc(ansi) as isize);
        let alias_w = GetWindowLongPtrW(h, GWLP_WNDPROC) as usize;
        let mut line = [0xccu8; 8];
        let p = line.as_mut_ptr().add(1).cast::<u16>();
        p.write_unaligned(2);
        assert_eq!(
            message::CallWindowProcW(alias_w, h, wm::EM_GETLINE, 1, p as LPARAM),
            2
        );
        assert_eq!(line, [0xcc, 0x4c, 0x75, 0xe9, 0, 0xcc, 0xcc, 0xcc]);
        assert_eq!(
            message::CallWindowProcW(alias_w, h, wm::EM_GETLINE, 1, -1),
            0
        );
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        let mut storage = [0u8; 50];
        let msg = storage.as_mut_ptr().add(1).cast::<MSG>();
        msg.write_unaligned(MSG {
            message: wm::CHAR,
            wparam: 0xe9,
            ..MSG::default()
        });
        assert_eq!(
            message::CallWindowProcW(alias_w, h, wm::GETDLGCODE, 0, msg as LPARAM),
            0xa9c3
        );
        assert_eq!(msg.read_unaligned().wparam, 0xe9);

        SetWindowLongPtrW(h, GWLP_WNDPROC, register_typed_host_wndproc(wide) as isize);
        let alias_a = GetWindowLongPtrA(h, GWLP_WNDPROC) as usize;
        line.fill(0xcc);
        p.write_unaligned(4);
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::EM_GETLINE, 1, p as LPARAM),
            3
        );
        assert_eq!(&line[1..5], "界\0".as_bytes());
        assert_eq!(line[5], 0xcc);
        p.write_unaligned(5);
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::EM_GETLINE, 1, p as LPARAM),
            5
        );
        assert_eq!(&line[1..6], "界é".as_bytes());
        assert_eq!(line[6], 0xcc);
        msg.write_unaligned(MSG {
            message: wm::CHAR,
            wparam: 0xa9c3,
            ..MSG::default()
        });
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::GETDLGCODE, 0, msg as LPARAM),
            0xe9
        );
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::GETDLGCODE, 0, -1),
            0
        );
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
    });
}

#[test]
fn mdi_aliases_preserve_atoms_and_owner_draw_lists_preserve_item_data() {
    with_windows("EncodingMdiSlots", |_, h| unsafe {
        let units = crate::strings::to_wide_z("組合");
        let text = c"組合";
        SetWindowLongPtrA(h, GWLP_WNDPROC, register_typed_host_wndproc(ansi) as isize);
        let alias_w = GetWindowLongPtrW(h, GWLP_WNDPROC) as usize;
        let mut storage = [0u8; 58];
        let mdi = storage.as_mut_ptr().add(1).cast::<usize>();
        mdi.write_unaligned(0x4321);
        mdi.add(1).write_unaligned(units.as_ptr() as usize);
        mdi.add(6).write_unaligned(0x9876_5432);
        assert_eq!(
            message::CallWindowProcW(alias_w, h, WM_MDICREATE, 0, mdi as LPARAM),
            0x9876_5432
        );
        assert_eq!(mdi.add(1).read_unaligned(), units.as_ptr() as usize);
        assert_eq!(message::CallWindowProcW(alias_w, h, WM_MDICREATE, 0, -1), 0);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);

        let base = GetWindowLongW(h, GWL_STYLE);
        for (m, strings) in [(LB_ADDSTRING, 0x40), (CB_FINDSTRING, 0x200)] {
            SetWindowLongW(h, GWL_STYLE, base | 0x10);
            assert_eq!(message::CallWindowProcW(alias_w, h, m, 0, OPAQUE), OPAQUE);
            SetWindowLongW(h, GWL_STYLE, base | 0x10 | strings);
            assert_eq!(
                message::CallWindowProcW(alias_w, h, m, 0, units.as_ptr() as LPARAM),
                7
            );
            assert_eq!(message::CallWindowProcW(alias_w, h, m, 0, OPAQUE), -1);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
        }
        SetWindowLongW(h, GWL_STYLE, base);
        SetWindowLongPtrW(h, GWLP_WNDPROC, register_typed_host_wndproc(wide) as isize);
        let alias_a = GetWindowLongPtrA(h, GWLP_WNDPROC) as usize;
        mdi.write_unaligned(text.as_ptr() as usize);
        mdi.add(1).write_unaligned(0x4321);
        assert_eq!(
            message::CallWindowProcA(alias_a, h, WM_MDICREATE, 0, mdi as LPARAM),
            8
        );
        assert_eq!(
            message::CallWindowProcA(alias_a, h, CB_FINDSTRING, 0, text.as_ptr() as LPARAM),
            7
        );
    });
}
