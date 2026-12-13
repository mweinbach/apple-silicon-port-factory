//! Win64 SendIMEMessageEx for a selected IMM driver. The legacy request is
//! an HGLOBAL containing IMESTRUCT, not a pointer retained by the window.
//! Contract: Microsoft Learn “SendIMEMessageExA” and “IMESTRUCT”.
//! ABI and constants: Wine 12.0-rc2 include/ime.h and user32.spec.

use super::super::{
    read_input, window_input_context, ImmConfigureIMEA, ImmConfigureIMEW, ImmGetOpenStatus,
    ImmSetCompositionFontA, ImmSetCompositionFontW, ImmSetCompositionWindow,
    ImmSetConversionStatus, ImmSetOpenStatus,
};
use super::selection;
use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
use crate::types::{FALSE, HANDLE, HWND};
use crate::user32::{guest, input, window, POINT};
use std::cell::Cell;

const ERROR: usize = 1;
const NO_IME: usize = 2;
const INVALID: usize = 0x11;
const NESTED: usize = 0x12;
const REQUEST_BYTES: usize = 56;

type Response = Result<isize, usize>;

thread_local! {
    static DISPATCHING: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Request {
    function: u32,
    param: usize,
    args: [usize; 3],
}

// No guest calls occur while the HGLOBAL is locked. The data address can
// change after GlobalUnlock, so copy inputs before running any callback.
unsafe fn with_block<T>(
    handle: usize,
    bytes: usize,
    write: bool,
    copy: impl FnOnce(*mut u8) -> T,
) -> Option<T> {
    let h = handle as HANDLE;
    if h.is_null() || bytes == 0 || GlobalSize(h) < bytes {
        return None;
    }
    let data = GlobalLock(h).cast::<u8>();
    if data.is_null() {
        return None;
    }
    let result = guest::valid(data as usize, bytes, write).then(|| copy(data));
    GlobalUnlock(h);
    result
}

impl Request {
    unsafe fn read(ptr: *const u8) -> Self {
        let word = |at| ptr.add(at).cast::<usize>().read_unaligned();
        Self {
            function: ptr.cast::<u32>().read_unaligned(),
            param: word(8),
            args: [word(32), word(40), word(48)],
        }
    }
    unsafe fn failure(&self, handle: usize, code: usize) {
        // Reentrant providers can release, resize or rewrite the request.
        // Do not overwrite a different request after returning to its owner.
        with_block(handle, REQUEST_BYTES, true, |ptr| {
            if Self::read(ptr) == *self {
                ptr.add(8).cast::<usize>().write_unaligned(code);
            }
        });
    }
}

// The Japanese legacy modes encode explicit choices in four groups.
// Preserve unrelated new-style flags such as IME_CMODE_SOFTKBD.
fn legacy_mode(mode: u32) -> isize {
    let language = match mode & 3 {
        1 => 0x04, // hiragana
        3 => 0x02, // katakana
        _ => 0x01,
    };
    language
        | if mode & 0x08 != 0 { 0x10 } else { 0x08 }
        | if mode & 0x10 != 0 { 0x20 } else { 0x40 }
        | if mode & 0x20 != 0 { 0x80 } else { 0x100 }
}

fn convert_mode(current: u32, request: usize, capabilities: u32) -> Result<u32, usize> {
    if request & !0x1ff != 0 || request == 0 {
        return Err(INVALID);
    }
    let mut mode = current;
    match request & 7 {
        0 => {}
        1 => mode &= !3,
        2 => mode |= 3,
        4 => mode = (mode & !3) | 1,
        _ => return Err(INVALID),
    }
    for (on, off, bit) in [(0x10, 8, 8u32), (0x20, 0x40, 0x10), (0x80, 0x100, 0x20)] {
        match (request & on != 0, request & off != 0) {
            (true, true) => return Err(INVALID),
            (true, false) => mode |= bit,
            (false, true) => mode &= !bit,
            _ => {}
        }
    }
    if (current ^ mode) & !capabilities != 0 {
        return Err(INVALID);
    }
    Ok(mode)
}

unsafe fn word_block(handle: usize, wide: bool) -> Result<Option<Vec<u8>>, usize> {
    if handle == 0 {
        return Ok(None);
    }
    let width = if wide { 2 } else { 1 };
    let bytes = GlobalSize(handle as HANDLE).min(32768 * width);
    with_block(handle, bytes, false, |p| {
        let body = std::slice::from_raw_parts(p, bytes);
        let end = body
            .chunks_exact(width)
            .position(|part| part.iter().all(|&v| v == 0))?;
        Some(body[..(end + 1) * width].to_vec())
    })
    .flatten()
    .map(Some)
    .ok_or(ERROR)
}

unsafe fn set_font(himc: usize, handle: usize, wide: bool) -> Response {
    let success = if handle == 0 {
        let stock = crate::misc::gdi32::GetStockObject(13); // SYSTEM_FONT
        let mut font = [0u8; 92];
        if crate::misc::gdi32::GetObjectW(stock, 92, font.as_mut_ptr()) != 92 {
            return Err(ERROR);
        }
        ImmSetCompositionFontW(himc, font.as_ptr())
    } else if wide {
        let font = with_block(handle, 92, false, |p| p.cast::<[u8; 92]>().read_unaligned())
            .ok_or(ERROR)?;
        ImmSetCompositionFontW(himc, font.as_ptr())
    } else {
        let font = with_block(handle, 60, false, |p| p.cast::<[u8; 60]>().read_unaligned())
            .ok_or(ERROR)?;
        ImmSetCompositionFontA(himc, font.as_ptr())
    };
    // IME_SETCONVERSIONFONTEX has no subfunction result.
    (success != FALSE).then_some(0).ok_or(ERROR)
}

unsafe fn position(hwnd: HWND, himc: usize, request: Request) -> Response {
    let screen = matches!(request.param, 4 | 5);
    let point = |word: usize| -> Result<POINT, usize> {
        let mut p = POINT {
            x: word as i16 as i32,
            y: (word >> 16) as i16 as i32,
        };
        if screen && window::ScreenToClient(hwnd, &mut p) == FALSE {
            return Err(ERROR);
        }
        Ok(p)
    };
    let form = match request.param {
        0 => [0i32; 7], // MCW_DEFAULT -> CFS_DEFAULT
        2..=5 => {
            let start = point(request.args[0])?;
            if request.param & 1 == 0 {
                [2, start.x, start.y, 0, 0, 0, 0] // CFS_POINT
            } else {
                let tl = point(request.args[1])?;
                let br = point(request.args[2])?;
                if tl.x >= br.x || tl.y >= br.y {
                    return Err(INVALID);
                }
                [1, start.x, start.y, tl.x, tl.y, br.x, br.y] // CFS_RECT
            }
        }
        value => {
            log::warn!("SendIMEMessageEx: unsupported conversion window flags {value:#x}");
            return Err(INVALID);
        }
    };
    (ImmSetCompositionWindow(himc, form.as_ptr().cast()) != FALSE)
        .then_some(1)
        .ok_or(ERROR)
}

unsafe fn apply(hwnd: HWND, request: Request, wide: bool) -> Response {
    let layout = input::GetKeyboardLayout(0);
    let himc = window_input_context(hwnd);
    let provider = selection::selected(himc).ok_or(NO_IME)?;
    if input::GetKeyboardLayout(0) != layout || window_input_context(hwnd) != himc {
        return Err(NO_IME);
    }
    match request.function {
        4 => {
            let old = ImmGetOpenStatus(himc);
            let new = (request.param != 0) as i32;
            // This path always has a live driver. NotifyIME handles
            // pending conversion when it receives IMC_SETOPENSTATUS.
            (ImmSetOpenStatus(himc, new) != FALSE)
                .then_some(old as isize)
                .ok_or(ERROR)
        }
        5 => Ok(ImmGetOpenStatus(himc) as isize),
        8 => position(hwnd, himc, request),
        0x10 | 0x11 if layout as u16 == 0x0411 => {
            let (mode, sent) =
                read_input(himc, |ctx| (ctx.conversion, ctx.sentence)).ok_or(NO_IME)?;
            if request.function == 0x10 {
                let next = convert_mode(mode, request.param, provider.info[2])?;
                if ImmSetConversionStatus(himc, next, sent) == FALSE {
                    return Err(ERROR);
                }
            }
            Ok(legacy_mode(mode))
        }
        0x18 if request.args[2] == 0 => {
            let word = word_block(request.args[0], wide)?;
            let reading = word_block(request.args[1], wide)?;
            let address = |v: &Option<Vec<u8>>| v.as_ref().map_or(0, |s| s.as_ptr() as usize);
            let mut pair = [address(&reading), address(&word)];
            let configure = if wide {
                ImmConfigureIMEW
            } else {
                ImmConfigureIMEA
            };
            (configure(layout, hwnd, 2, pair.as_mut_ptr().cast()) != FALSE)
                .then_some(1)
                .ok_or(ERROR)
        }
        0x19 => set_font(himc, request.args[0], wide),
        code => {
            log::warn!("SendIMEMessageEx: unsupported request {code:#x} for layout {layout:#x}");
            Err(INVALID)
        }
    }
}

pub(crate) unsafe fn send_ime_request(hwnd: HWND, param: isize, wide: bool) -> isize {
    let handle = param as usize;
    let Some(request) = with_block(handle, REQUEST_BYTES, true, |p| Request::read(p)) else {
        return 0;
    };
    let response = DISPATCHING.with(|active| {
        if active.replace(true) {
            return Err(NESTED);
        }
        let result = apply(hwnd, request, wide);
        active.set(false);
        result
    });
    match response {
        Ok(value) => value,
        Err(code) => {
            request.failure(handle, code);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree};
    use crate::user32::misc::{SendIMEMessageExA, SendIMEMessageExW};

    #[test]
    fn legacy_conversion_pairs_are_exclusive_and_preserve_unrelated_bits() {
        for lang in [0, 1, 3] {
            for bits in 0..8 {
                let mode = lang | (bits << 3) | 0x480;
                assert_eq!(
                    convert_mode(0x480, legacy_mode(mode) as usize, !0),
                    Ok(mode)
                );
            }
        }
        assert_eq!(convert_mode(0x441, 0x10, 8), Ok(0x449));
        for mode in [0, 3, 5, 6, 7, 0x18, 0x60, 0x180, 0x200, usize::MAX] {
            assert_eq!(convert_mode(0x480, mode, !0), Err(INVALID));
        }
        assert_eq!(convert_mode(0, 2, 1), Err(INVALID));
    }

    #[test]
    fn global_request_checks_bounds_and_reports_errors_in_the_original_word() {
        type Send = unsafe extern "win64" fn(HWND, isize) -> isize;
        for (name, api) in [
            ("SendIMEMessageExA", SendIMEMessageExA as Send),
            ("SendIMEMessageExW", SendIMEMessageExW as Send),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(api as *const ()));
            unsafe {
                let h = GlobalAlloc(0x42, REQUEST_BYTES + 8);
                assert!(!h.is_null());
                let hwnd = std::ptr::null_mut();
                let fields = GlobalLock(h).cast::<usize>();
                assert!(!fields.is_null());
                fields.write_unaligned(0x10);
                fields.add(1).write_unaligned(123);
                fields.add(7).write_unaligned(0xfeed);
                GlobalUnlock(h);
                assert_eq!(api(hwnd, h as isize), 0);
                assert_eq!(
                    with_block(h as usize, 64, false, |p| p
                        .cast::<usize>()
                        .add(1)
                        .read_unaligned()),
                    Some(NO_IME)
                );
                DISPATCHING.with(|active| {
                    active.set(true);
                    assert_eq!(api(hwnd, h as isize), 0);
                    assert!(active.replace(false));
                });
                let p = GlobalLock(h).cast::<usize>();
                assert_eq!(p.add(1).read_unaligned(), NESTED);
                assert_eq!(p.add(7).read_unaligned(), 0xfeed);
                GlobalUnlock(h);
                assert!(GlobalFree(h).is_null());
                let short = GlobalAlloc(0x42, 16);
                assert_eq!(api(hwnd, short as isize), 0);
                assert!(GlobalFree(short).is_null());
            }
        }
    }
}
