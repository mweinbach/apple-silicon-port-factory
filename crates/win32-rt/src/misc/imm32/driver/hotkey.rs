//! Language-specific IME mode transitions for a selected guest provider.
//! The identifiers are documented by Microsoft in “IME Hot Key Identifiers”
//! and “IME Conversion Mode Values”. The ABI follows Wine 12.0-rc2
//! include/imm.h and dlls/imm32/imm32.spec.

use super::{
    read_input, selection, window_input_context, ImmSetConversionStatus, ImmSetOpenStatus,
};
use crate::types::{BOOL, FALSE, HWND};
use crate::user32::input;

const NATIVE: u32 = 1;
const FULLSHAPE: u32 = 8;
const HANJA: u32 = 0x40;
const SYMBOL: u32 = 0x400;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Command {
    OpenClose,
    Toggle(u32),
    Hanja,
    English,
}

impl Command {
    fn decode(lang: u16, id: u32) -> Option<Self> {
        match (lang, id) {
            (0x0411, 0x30) => Some(Self::OpenClose),
            (0x0412, 0x50) => Some(Self::Toggle(FULLSHAPE)),
            (0x0412, 0x51) => Some(Self::Hanja),
            (0x0412, 0x52) => Some(Self::English),
            (0x0804 | 0x1004, 0x11) | (0x0404 | 0x0c04 | 0x1404, 0x71) => {
                Some(Self::Toggle(FULLSHAPE))
            }
            (0x0804 | 0x1004, 0x12) | (0x0404 | 0x0c04 | 0x1404, 0x72) => {
                Some(Self::Toggle(SYMBOL))
            }
            _ => None,
        }
    }

    unsafe fn apply(self, himc: usize, capabilities: u32) -> BOOL {
        let Some((open, conversion, sentence)) =
            read_input(himc, |ctx| (ctx.open, ctx.conversion, ctx.sentence))
        else {
            return FALSE;
        };
        let next = match self {
            Self::OpenClose => return ImmSetOpenStatus(himc, (open == FALSE) as BOOL),
            Self::Toggle(bit) if capabilities & bit != 0 => conversion ^ bit,
            Self::English if capabilities & NATIVE != 0 => conversion & !(NATIVE | HANJA),
            Self::Hanja if capabilities & (NATIVE | HANJA) == NATIVE | HANJA => {
                conversion | NATIVE | HANJA
            }
            _ => return FALSE,
        };
        ImmSetConversionStatus(himc, next, sentence)
    }
}

pub unsafe extern "win64" fn ImmSimulateHotKey(hwnd: HWND, id: u32) -> BOOL {
    let layout = input::GetKeyboardLayout(0);
    let Some(command) = Command::decode(layout as u16, id) else {
        if matches!(id, 0x10 | 0x70 | 0x100..=0x11f | 0x200..=0x21f) {
            log::warn!("ImmSimulateHotKey: no switch or private IME binding for {id:#x}");
        }
        return FALSE;
    };
    let himc = window_input_context(hwnd);
    let Some(provider) = selection::selected(himc) else {
        return FALSE;
    };
    // Selection can invoke guest code which reassigns the window context.
    if input::GetKeyboardLayout(0) != layout || window_input_context(hwnd) != himc {
        return FALSE;
    }
    command.apply(himc, provider.info[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::imm32::{ImmCreateContext, ImmDestroyContext, ImmGetOpenStatus};
    use crate::types::TRUE;

    #[test]
    fn mode_hotkeys_check_language_capabilities_and_preserve_sentence_state() {
        let api: unsafe extern "win64" fn(HWND, u32) -> BOOL = ImmSimulateHotKey;
        assert_eq!(
            crate::lookup("imm32.dll", "ImmSimulateHotKey"),
            Some(api as *const ())
        );
        assert_eq!(Command::decode(0x0411, 0x52), None);
        assert_eq!(Command::decode(0x0404, 0x11), None);
        assert_eq!(Command::decode(0x0c04, 0x72), Some(Command::Toggle(SYMBOL)));
        assert_eq!(
            Command::decode(0x0412, 0x50),
            Some(Command::Toggle(FULLSHAPE))
        );
        unsafe {
            assert_eq!(api(std::ptr::null_mut(), 0x203), FALSE);
            let h = ImmCreateContext();
            assert_ne!(h, 0);
            let open = Command::decode(0x0411, 0x30).unwrap();
            assert_eq!(open.apply(h, 0), TRUE);
            assert_eq!(ImmGetOpenStatus(h), TRUE);
            assert_eq!(open.apply(h, 0), TRUE);
            assert_eq!(ImmGetOpenStatus(h), FALSE);
            assert_eq!(ImmSetConversionStatus(h, 0x10, 6), TRUE);
            let query = || read_input(h, |v| (v.conversion, v.sentence)).unwrap();
            let shape = Command::decode(0x0804, 0x11).unwrap();
            assert_eq!(shape.apply(h, 0), FALSE);
            assert_eq!(query(), (0x10, 6));
            assert_eq!(shape.apply(h, FULLSHAPE), TRUE);
            assert_eq!(query(), (0x18, 6));
            assert_eq!(Command::Hanja.apply(h, NATIVE), FALSE);
            assert_eq!(Command::Hanja.apply(h, HANJA | NATIVE), TRUE);
            assert_eq!(query(), (0x59, 6));
            assert_eq!(Command::English.apply(h, NATIVE), TRUE);
            assert_eq!(query(), (0x18, 6));
            assert_eq!(ImmDestroyContext(h), TRUE);
            assert_eq!(shape.apply(h, !0), FALSE);
        }
    }
}
