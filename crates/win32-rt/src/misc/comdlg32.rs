//! comdlg32.dll: Common Dialog Box Library (Open/Save File, Color, Font dialogs)
//! for non-gaming desktop applications.

use crate::types::*;
use std::cell::Cell;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

mod retail;
pub use retail::{dwLBSubclass, dwOKSubclass, LoadAlterBitmap, WantArrows};
// @exports LoadAlterBitmap WantArrows dwLBSubclass dwOKSubclass

pub(in crate::misc) mod wine_file;
pub use wine_file::{GetOpenFileNameA, GetOpenFileNameW, GetSaveFileNameA, GetSaveFileNameW};
// @exports GetOpenFileNameA GetOpenFileNameW GetSaveFileNameA GetSaveFileNameW

mod wine_print;
pub use wine_print::{PageSetupDlgA, PageSetupDlgW, PrintDlgA, PrintDlgExA, PrintDlgExW, PrintDlgW};
// @exports PageSetupDlgA PageSetupDlgW PrintDlgA PrintDlgExA PrintDlgExW PrintDlgW

mod wine_find;
pub use wine_find::{FindTextA, FindTextW, ReplaceTextA, ReplaceTextW};
// @exports FindTextA FindTextW ReplaceTextA ReplaceTextW

// Wine 12.0-rc2 dlls/comdlg32/cdlg32.c uses thread-local extended errors.
thread_local! {
    static LAST_COMMDLG_ERR: Cell<u32> = const { Cell::new(0) };
}

pub unsafe extern "win64" fn CommDlgExtendedError() -> u32 {
    LAST_COMMDLG_ERR.get()
}

pub unsafe extern "win64" fn ChooseColorW(_cc: *mut u8) -> BOOL {
    LAST_COMMDLG_ERR.set(0);
    FALSE
}

pub unsafe extern "win64" fn ChooseColorA(cc: *mut u8) -> BOOL {
    ChooseColorW(cc)
}

pub unsafe extern "win64" fn ChooseFontW(_cf: *mut u8) -> BOOL {
    LAST_COMMDLG_ERR.set(0);
    FALSE
}

pub unsafe extern "win64" fn ChooseFontA(cf: *mut u8) -> BOOL {
    ChooseFontW(cf)
}

// Adapted from Wine 12.0-rc2 dlls/comdlg32/filedlg.c, LGPL-2.1-or-later.
// Copyright 1999 Francois Boisvert and 1999, 2000 Juergen Schmied.
// Work in raw byte/WCHAR offsets to preserve the caller's spelling and to
// count a UTF-8 process ACP in bytes. The ANSI size query works without dst.
unsafe fn file_title<T: Copy + Into<u16>>(file: *const T, out: *mut T, cap: u16) -> i16 {
    if file.is_null() {
        return -1;
    }
    let mut begin = 0;
    let mut len = 0;
    loop {
        match file.add(len).read_unaligned().into() {
            0 => break,
            42 | 91 | 93 => return -1, // '*', '[' or ']'
            47 | 58 | 92 => begin = len + 1, // '/', ':' or '\'
            _ => {}
        }
        len += 1;
    }
    if begin == len {
        return -1;
    }
    let needed = len - begin + 1;
    if out.is_null() || needed > cap as usize {
        return i16::try_from(needed).unwrap_or(-1);
    }
    // GetFileTitle can be used in place, even on a packed wide buffer.
    std::ptr::copy(file.add(begin).cast::<u8>(), out.cast(), needed * std::mem::size_of::<T>());
    0
}

pub unsafe extern "win64" fn GetFileTitleA(file: LPCSTR, out: LPSTR, cap: u16) -> i16 {
    file_title(file, out, cap)
}

pub unsafe extern "win64" fn GetFileTitleW(file: LPCWSTR, out: LPWSTR, cap: u16) -> i16 {
    if out.is_null() {
        return -1;
    }
    file_title(file, out, cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_file_title_a_extracts_basename_and_sizes() {
        unsafe {
            assert_eq!(GetFileTitleA(std::ptr::null(), std::ptr::null_mut(), 0), -1);
            let p = b"C:\\Games\\Example\\Spider.exe\0";
            let need = GetFileTitleA(p.as_ptr(), std::ptr::null_mut(), 0);
            assert_eq!(need, 11); // "Spider.exe\0"
            let mut buf = [0u8; 32];
            assert_eq!(GetFileTitleA(p.as_ptr(), buf.as_mut_ptr(), 4), 11);
            assert_eq!(GetFileTitleA(p.as_ptr(), buf.as_mut_ptr(), 32), 0);
            assert_eq!(&buf[..11], b"Spider.exe\0");
        }
    }

    #[test]
    fn file_title_preserves_utf16_and_packed_in_place_output() {
        unsafe {
            let mut buffer = [0xabu8; 66];
            let p = buffer.as_mut_ptr().add(1).cast::<u16>();
            let name = crate::strings::to_wide_z("C:/例/日本.txt");
            for (i, &c) in name.iter().enumerate() {
                p.add(i).write_unaligned(c);
            }
            assert_eq!(GetFileTitleW(p, std::ptr::null_mut(), 0), -1);
            assert_eq!(GetFileTitleW(p, p, 6), 7);
            assert_eq!(crate::strings::from_wide(p), "C:/例/日本.txt");
            assert_eq!(GetFileTitleW(p, p, 7), 0);
            assert_eq!(crate::strings::from_wide(p), "日本.txt");
            assert_eq!(buffer[0], 0xab);
            assert_eq!(buffer[65], 0xab);
        }
    }

    #[test]
    fn invalid_titles_leave_the_destination_unchanged() {
        for name in ["", "C:", "dir/", "dir\\", "a*b", "[group]\\file", "foo]"] {
            unsafe {
                let mut out = [0xccu16; 32];
                let w = crate::strings::to_wide_z(name);
                assert_eq!(GetFileTitleW(w.as_ptr(), out.as_mut_ptr(), 32), -1);
                assert_eq!(out, [0xcc; 32]);
                let a = format!("{name}\0");
                assert_eq!(GetFileTitleA(a.as_ptr(), out.as_mut_ptr().cast(), 64), -1);
                assert_eq!(out, [0xcc; 32]);
            }
        }
    }

    #[test]
    fn extended_error_is_owned_by_the_calling_thread() {
        unsafe {
            GetOpenFileNameW(std::ptr::null_mut());
            assert_eq!(CommDlgExtendedError(), 0xffff);
            assert_eq!(std::thread::spawn(|| CommDlgExtendedError()).join().unwrap(), 0);
            assert_eq!(CommDlgExtendedError(), 0xffff);
            LAST_COMMDLG_ERR.set(0);
        }
    }
}
