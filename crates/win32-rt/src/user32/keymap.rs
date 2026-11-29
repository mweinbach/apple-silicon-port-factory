//! Key tables: macOS virtual key codes (`kVK_*`, positional) → Windows
//! Set-1 scan codes and US-layout virtual keys; `MapVirtualKey`; a US-layout
//! character table for `ToUnicode` and synthetic `TranslateMessage`.
//!
//! VKs are positional (US layout): the key labelled A on an AZERTY keyboard
//! reports VK 'Q', as the game's scan-code based bindings expect. Text
//! input (WM_CHAR) uses the characters AppKit produced, so it follows the
//! active layout.

pub const VK_LBUTTON: u8 = 0x01;
pub const VK_RBUTTON: u8 = 0x02;
pub const VK_MBUTTON: u8 = 0x04;
pub const VK_XBUTTON1: u8 = 0x05;
pub const VK_XBUTTON2: u8 = 0x06;
pub const VK_BACK: u8 = 0x08;
pub const VK_TAB: u8 = 0x09;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_SHIFT: u8 = 0x10;
pub const VK_CONTROL: u8 = 0x11;
pub const VK_MENU: u8 = 0x12;
pub const VK_CAPITAL: u8 = 0x14;
pub const VK_ESCAPE: u8 = 0x1B;
pub const VK_F10: u8 = 0x79;
pub const VK_NUMLOCK: u8 = 0x90;
pub const VK_LSHIFT: u8 = 0xA0;
pub const VK_RSHIFT: u8 = 0xA1;
pub const VK_LCONTROL: u8 = 0xA2;
pub const VK_RCONTROL: u8 = 0xA3;
pub const VK_LMENU: u8 = 0xA4;
pub const VK_RMENU: u8 = 0xA5;

/// One physical key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// macOS `kVK_*` code.
    pub mac: u16,
    /// Windows Set-1 scan code (without the E0 prefix).
    pub scan: u8,
    /// E0-prefixed ("extended") key.
    pub ext: bool,
    /// Virtual key as reported in WM_KEYDOWN (generic VK_SHIFT/CONTROL/MENU for modifiers).
    pub vk: u8,
    /// Left/right specific VK for modifiers (equal to `vk` otherwise).
    pub vk_lr: u8,
}

const fn k(mac: u16, scan: u8, ext: bool, vk: u8) -> Key {
    Key { mac, scan, ext, vk, vk_lr: vk }
}
const fn m(mac: u16, scan: u8, ext: bool, vk: u8, vk_lr: u8) -> Key {
    Key { mac, scan, ext, vk, vk_lr }
}

pub static KEYS: &[Key] = &[
    k(0x00, 0x1E, false, b'A'),
    k(0x01, 0x1F, false, b'S'),
    k(0x02, 0x20, false, b'D'),
    k(0x03, 0x21, false, b'F'),
    k(0x04, 0x23, false, b'H'),
    k(0x05, 0x22, false, b'G'),
    k(0x06, 0x2C, false, b'Z'),
    k(0x07, 0x2D, false, b'X'),
    k(0x08, 0x2E, false, b'C'),
    k(0x09, 0x2F, false, b'V'),
    k(0x0A, 0x56, false, 0xE2), // ISO section -> VK_OEM_102
    k(0x0B, 0x30, false, b'B'),
    k(0x0C, 0x10, false, b'Q'),
    k(0x0D, 0x11, false, b'W'),
    k(0x0E, 0x12, false, b'E'),
    k(0x0F, 0x13, false, b'R'),
    k(0x10, 0x15, false, b'Y'),
    k(0x11, 0x14, false, b'T'),
    k(0x12, 0x02, false, b'1'),
    k(0x13, 0x03, false, b'2'),
    k(0x14, 0x04, false, b'3'),
    k(0x15, 0x05, false, b'4'),
    k(0x16, 0x07, false, b'6'),
    k(0x17, 0x06, false, b'5'),
    k(0x18, 0x0D, false, 0xBB), // = VK_OEM_PLUS
    k(0x19, 0x0A, false, b'9'),
    k(0x1A, 0x08, false, b'7'),
    k(0x1B, 0x0C, false, 0xBD), // - VK_OEM_MINUS
    k(0x1C, 0x09, false, b'8'),
    k(0x1D, 0x0B, false, b'0'),
    k(0x1E, 0x1B, false, 0xDD), // ] VK_OEM_6
    k(0x1F, 0x18, false, b'O'),
    k(0x20, 0x16, false, b'U'),
    k(0x21, 0x1A, false, 0xDB), // [ VK_OEM_4
    k(0x22, 0x17, false, b'I'),
    k(0x23, 0x19, false, b'P'),
    k(0x24, 0x1C, false, VK_RETURN),
    k(0x25, 0x26, false, b'L'),
    k(0x26, 0x24, false, b'J'),
    k(0x27, 0x28, false, 0xDE), // ' VK_OEM_7
    k(0x28, 0x25, false, b'K'),
    k(0x29, 0x27, false, 0xBA), // ; VK_OEM_1
    k(0x2A, 0x2B, false, 0xDC), // \ VK_OEM_5
    k(0x2B, 0x33, false, 0xBC), // , VK_OEM_COMMA
    k(0x2C, 0x35, false, 0xBF), // / VK_OEM_2
    k(0x2D, 0x31, false, b'N'),
    k(0x2E, 0x32, false, b'M'),
    k(0x2F, 0x34, false, 0xBE), // . VK_OEM_PERIOD
    k(0x30, 0x0F, false, VK_TAB),
    k(0x31, 0x39, false, 0x20), // space
    k(0x32, 0x29, false, 0xC0), // ` VK_OEM_3
    k(0x33, 0x0E, false, VK_BACK),
    k(0x35, 0x01, false, VK_ESCAPE),
    m(0x38, 0x2A, false, VK_SHIFT, VK_LSHIFT),
    k(0x39, 0x3A, false, VK_CAPITAL),
    m(0x3A, 0x38, false, VK_MENU, VK_LMENU),
    m(0x3B, 0x1D, false, VK_CONTROL, VK_LCONTROL),
    m(0x3C, 0x36, false, VK_SHIFT, VK_RSHIFT),
    m(0x3D, 0x38, true, VK_MENU, VK_RMENU),
    m(0x3E, 0x1D, true, VK_CONTROL, VK_RCONTROL),
    k(0x40, 0x68, false, 0x80), // F17
    k(0x41, 0x53, false, 0x6E), // keypad . VK_DECIMAL
    k(0x43, 0x37, false, 0x6A), // keypad * VK_MULTIPLY
    k(0x45, 0x4E, false, 0x6B), // keypad + VK_ADD
    k(0x47, 0x45, true, VK_NUMLOCK), // keypad Clear sits where Num Lock is
    k(0x48, 0x30, true, 0xAF), // volume up
    k(0x49, 0x2E, true, 0xAE), // volume down
    k(0x4A, 0x20, true, 0xAD), // mute
    k(0x4B, 0x35, true, 0x6F), // keypad / VK_DIVIDE
    k(0x4C, 0x1C, true, VK_RETURN), // keypad enter
    k(0x4E, 0x4A, false, 0x6D), // keypad - VK_SUBTRACT
    k(0x4F, 0x69, false, 0x81), // F18
    k(0x50, 0x6A, false, 0x82), // F19
    k(0x51, 0x59, false, 0x92), // keypad = VK_OEM_NEC_EQUAL
    k(0x52, 0x52, false, 0x60),
    k(0x53, 0x4F, false, 0x61),
    k(0x54, 0x50, false, 0x62),
    k(0x55, 0x51, false, 0x63),
    k(0x56, 0x4B, false, 0x64),
    k(0x57, 0x4C, false, 0x65),
    k(0x58, 0x4D, false, 0x66),
    k(0x59, 0x47, false, 0x67),
    k(0x5A, 0x6B, false, 0x83), // F20
    k(0x5B, 0x48, false, 0x68),
    k(0x5C, 0x49, false, 0x69),
    k(0x5E, 0x73, false, 0xC1), // JIS underscore -> VK_ABNT_C1
    k(0x5F, 0x7E, false, 0x6C), // JIS keypad comma -> VK_SEPARATOR
    k(0x60, 0x3F, false, 0x74), // F5
    k(0x61, 0x40, false, 0x75), // F6
    k(0x62, 0x41, false, 0x76), // F7
    k(0x63, 0x3D, false, 0x72), // F3
    k(0x64, 0x42, false, 0x77), // F8
    k(0x65, 0x43, false, 0x78), // F9
    k(0x67, 0x57, false, 0x7A), // F11
    k(0x69, 0x64, false, 0x7C), // F13
    k(0x6A, 0x67, false, 0x7F), // F16
    k(0x6B, 0x65, false, 0x7D), // F14
    k(0x6D, 0x44, false, VK_F10),
    k(0x6E, 0x5D, true, 0x5D), // context menu -> VK_APPS
    k(0x6F, 0x58, false, 0x7B), // F12
    k(0x71, 0x66, false, 0x7E), // F15
    k(0x72, 0x52, true, 0x2D), // Help/Insert -> VK_INSERT
    k(0x73, 0x47, true, 0x24), // Home
    k(0x74, 0x49, true, 0x21), // Page Up
    k(0x75, 0x53, true, 0x2E), // Forward delete -> VK_DELETE
    k(0x76, 0x3E, false, 0x73), // F4
    k(0x77, 0x4F, true, 0x23), // End
    k(0x78, 0x3C, false, 0x71), // F2
    k(0x79, 0x51, true, 0x22), // Page Down
    k(0x7A, 0x3B, false, 0x70), // F1
    k(0x7B, 0x4B, true, 0x25), // Left
    k(0x7C, 0x4D, true, 0x27), // Right
    k(0x7D, 0x50, true, 0x28), // Down
    k(0x7E, 0x48, true, 0x26), // Up
];

pub fn from_mac(code: u16) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.mac == code)
}

pub fn from_vk(vk: u32) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.vk_lr as u32 == vk).or_else(|| KEYS.iter().find(|k| k.vk as u32 == vk))
}

pub fn from_scan(scan: u32, ext: bool) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.scan as u32 == scan && k.ext == ext).or_else(|| KEYS.iter().find(|k| k.scan as u32 == scan))
}

/// True for virtual keys that can legitimately produce character output in
/// `ToUnicode` / `ToUnicodeEx` (excludes modifiers, arrows, function keys,
/// lock keys, and mouse buttons so macOS control codes don't leak through and
/// modifier presses never disturb dead-key state).
pub fn is_character_vk(vk: u32) -> bool {
    matches!(
        vk as u8,
        b'A'..=b'Z'
            | b'0'..=b'9'
            | 0x20
            | VK_RETURN
            | VK_TAB
            | VK_BACK
            | VK_ESCAPE
            | 0x60..=0x6F
            | 0x92
            | 0xBA..=0xC1
            | 0xDB..=0xDF
            | 0xE2
    )
}

/// Resolve a Windows `(vk, scan)` pair to a macOS `kVK_*` keycode.
pub fn vk_to_mac(vk: u32, scan: u32) -> Option<u16> {
    if let Some(k) = from_vk(vk) {
        return Some(k.mac);
    }
    let sc = scan & 0xFF;
    if sc != 0 {
        let ext = (scan & 0xFF00) == 0xE000;
        if let Some(k) = from_scan(sc, ext) {
            return Some(k.mac);
        }
    }
    None
}

/// US-layout character for a VK (None for non-character keys).
pub fn us_char(vk: u32, shift: bool, caps: bool) -> Option<u16> {
    let c = match vk as u8 {
        b'A'..=b'Z' => {
            let upper = shift ^ caps;
            if upper {
                vk as u8
            } else {
                vk as u8 + 32
            }
        }
        b'0'..=b'9' => {
            if shift {
                b")!@#$%^&*("[(vk as u8 - b'0') as usize]
            } else {
                vk as u8
            }
        }
        0x20 => b' ',
        VK_RETURN => b'\r',
        VK_TAB => b'\t',
        VK_BACK => 0x08,
        VK_ESCAPE => 0x1B,
        0xBA => if shift { b':' } else { b';' },
        0xBB => if shift { b'+' } else { b'=' },
        0xBC => if shift { b'<' } else { b',' },
        0xBD => if shift { b'_' } else { b'-' },
        0xBE => if shift { b'>' } else { b'.' },
        0xBF => if shift { b'?' } else { b'/' },
        0xC0 => if shift { b'~' } else { b'`' },
        0xDB => if shift { b'{' } else { b'[' },
        0xDC => if shift { b'|' } else { b'\\' },
        0xDD => if shift { b'}' } else { b']' },
        0xDE => if shift { b'"' } else { b'\'' },
        0x60..=0x69 => b'0' + (vk as u8 - 0x60),
        0x6A => b'*',
        0x6B => b'+',
        0x6D => b'-',
        0x6E => b'.',
        0x6F => b'/',
        _ => return None,
    };
    Some(c as u16)
}

pub const MAPVK_VK_TO_VSC: u32 = 0;
pub const MAPVK_VSC_TO_VK: u32 = 1;
pub const MAPVK_VK_TO_CHAR: u32 = 2;
pub const MAPVK_VSC_TO_VK_EX: u32 = 3;
pub const MAPVK_VK_TO_VSC_EX: u32 = 4;

// Based on Wine 11.23 dlls/win32u/input.c + include/kbd.h (LGPL-2.1-or-later):
// Complete US keyboard KBD_TYPE=4 Set-1 scancode tables (base, E0, E1).
const VK_CANCEL: u8 = 0x03;
const VK_CLEAR: u8 = 0x0C;
const VK_PAUSE: u8 = 0x13;
const VK_PRIOR: u8 = 0x21;
const VK_NEXT: u8 = 0x22;
const VK_END: u8 = 0x23;
const VK_HOME: u8 = 0x24;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;
const VK_SNAPSHOT: u8 = 0x2C;
const VK_INSERT: u8 = 0x2D;
const VK_DELETE: u8 = 0x2E;
const VK_HELP: u8 = 0x2F;
const VK_LWIN: u8 = 0x5B;
const VK_RWIN: u8 = 0x5C;
const VK_APPS: u8 = 0x5D;
const VK_SLEEP: u8 = 0x5F;
const VK_NUMPAD0: u8 = 0x60;
const VK_NUMPAD1: u8 = 0x61;
const VK_NUMPAD2: u8 = 0x62;
const VK_NUMPAD3: u8 = 0x63;
const VK_NUMPAD4: u8 = 0x64;
const VK_NUMPAD5: u8 = 0x65;
const VK_NUMPAD6: u8 = 0x66;
const VK_NUMPAD7: u8 = 0x67;
const VK_NUMPAD8: u8 = 0x68;
const VK_NUMPAD9: u8 = 0x69;
const VK_MULTIPLY: u8 = 0x6A;
const VK_ADD: u8 = 0x6B;
const VK_SUBTRACT: u8 = 0x6D;
const VK_DECIMAL: u8 = 0x6E;
const VK_DIVIDE: u8 = 0x6F;
const VK_F1: u8 = 0x70;
const VK_F24: u8 = 0x87;
const VK_SCROLL: u8 = 0x91;

/// Base Set-1 scancode (0x00..=0x7E) -> virtual key (0 = unmapped).
/// Based on Wine 11.23 dlls/win32u/input.c `vsc_to_vk` + include/kbd.h (LGPL-2.1-or-later).
static VSC_TO_VK: [u8; 0x7F] = [
    0x00,      VK_ESCAPE, b'1',      b'2',      b'3',      b'4',      b'5',      b'6',      // 0x00..0x07
    b'7',      b'8',      b'9',      b'0',      0xBD,      0xBB,      VK_BACK,   VK_TAB,    // 0x08..0x0F
    b'Q',      b'W',      b'E',      b'R',      b'T',      b'Y',      b'U',      b'I',      // 0x10..0x17
    b'O',      b'P',      0xDB,      0xDD,      VK_RETURN, VK_LCONTROL, b'A',    b'S',      // 0x18..0x1F
    b'D',      b'F',      b'G',      b'H',      b'J',      b'K',      b'L',      0xBA,      // 0x20..0x27
    0xDE,      0xC0,      VK_LSHIFT, 0xDC,      b'Z',      b'X',      b'C',      b'V',      // 0x28..0x2F
    b'B',      b'N',      b'M',      0xBC,      0xBE,      0xBF,      VK_RSHIFT, VK_MULTIPLY,// 0x30..0x37
    VK_LMENU,  b' ',      VK_CAPITAL,0x70,      0x71,      0x72,      0x73,      0x74,      // 0x38..0x3F
    0x75,      0x76,      0x77,      0x78,      0x79,      VK_NUMLOCK,VK_SCROLL, VK_HOME,   // 0x40..0x47
    VK_UP,     VK_PRIOR,  VK_SUBTRACT, VK_LEFT, VK_CLEAR,  VK_RIGHT,  VK_ADD,    VK_END,    // 0x48..0x4F
    VK_DOWN,   VK_NEXT,   VK_INSERT, VK_DELETE, VK_SNAPSHOT, 0x00,    0xE2,      0x7A,      // 0x50..0x57
    0x7B,      VK_CLEAR,  0xEE,      0xF1,      0xEA,      0xF9,      0xF5,      0xF3,      // 0x58..0x5F
    0x00,      0x00,      0xFB,      VK_HELP,   0x7C,      0x7D,      0x7E,      0x7F,      // 0x60..0x67
    0x80,      0x81,      0x82,      0x83,      0x84,      0x85,      0x86,      0xED,      // 0x68..0x6F
    0x00,      0xE9,      0x00,      0xC1,      0x00,      0x00,      0x87,      0x00,      // 0x70..0x77
    0x00,      0x00,      0x00,      0xEB,      VK_TAB,    0x00,      0xC2,                 // 0x78..0x7E
];

/// E0-prefixed Set-1 scancode -> virtual key.
/// Based on Wine 11.23 dlls/win32u/input.c `vsc_to_vk_e0` (LGPL-2.1-or-later).
static VSC_TO_VK_E0: &[(u8, u8)] = &[
    (0x10, 0xB1), // VK_MEDIA_PREV_TRACK
    (0x19, 0xB0), // VK_MEDIA_NEXT_TRACK
    (0x1C, VK_RETURN),
    (0x1D, VK_RCONTROL),
    (0x20, 0xAD), // VK_VOLUME_MUTE
    (0x21, 0xB7), // VK_LAUNCH_APP2
    (0x22, 0xB3), // VK_MEDIA_PLAY_PAUSE
    (0x24, 0xB2), // VK_MEDIA_STOP
    (0x2E, 0xAE), // VK_VOLUME_DOWN
    (0x30, 0xAF), // VK_VOLUME_UP
    (0x32, 0xAC), // VK_BROWSER_HOME
    (0x35, VK_DIVIDE),
    (0x37, VK_SNAPSHOT),
    (0x38, VK_RMENU),
    (0x46, VK_CANCEL),
    (0x47, VK_HOME),
    (0x48, VK_UP),
    (0x49, VK_PRIOR),
    (0x4B, VK_LEFT),
    (0x4D, VK_RIGHT),
    (0x4F, VK_END),
    (0x50, VK_DOWN),
    (0x51, VK_NEXT),
    (0x52, VK_INSERT),
    (0x53, VK_DELETE),
    (0x5B, VK_LWIN),
    (0x5C, VK_RWIN),
    (0x5D, VK_APPS),
    (0x5F, VK_SLEEP),
    (0x65, 0xAA), // VK_BROWSER_SEARCH
    (0x66, 0xAB), // VK_BROWSER_FAVORITES
    (0x67, 0xA8), // VK_BROWSER_REFRESH
    (0x68, 0xA9), // VK_BROWSER_STOP
    (0x69, 0xA7), // VK_BROWSER_FORWARD
    (0x6A, 0xA6), // VK_BROWSER_BACK
    (0x6B, 0xB6), // VK_LAUNCH_APP1
    (0x6C, 0xB4), // VK_LAUNCH_MAIL
    (0x6D, 0xB5), // VK_LAUNCH_MEDIA_SELECT
];

/// E1-prefixed Set-1 scancode -> virtual key.
static VSC_TO_VK_E1: &[(u8, u8)] = &[
    (0x1D, VK_PAUSE),
];

/// Look up a `vsc2vk[0x300]` entry matching Wine 11.23 `kbd_tables_init_vsc2vk`:
/// `0x000..0x100` = base, `0x100..0x200` = E0, `0x200..0x300` = E1.
fn vsc2vk_at(idx: u32) -> u8 {
    match idx {
        0x000..=0x07E => VSC_TO_VK[idx as usize],
        0x100..=0x1FF => {
            let sc = (idx - 0x100) as u8;
            VSC_TO_VK_E0.iter().find(|&&(s, _)| s == sc).map_or(0, |&(_, vk)| vk)
        }
        0x200..=0x2FF => {
            let sc = (idx - 0x200) as u8;
            VSC_TO_VK_E1.iter().find(|&&(s, _)| s == sc).map_or(0, |&(_, vk)| vk)
        }
        _ => 0,
    }
}

/// 1:1 Unicode BMP uppercase conversion matching Windows `RtlUpcaseUnicodeChar`.
fn upcase_wch(ch: u16) -> u16 {
    if let Some(c) = char::from_u32(ch as u32) {
        let mut up = c.to_uppercase();
        if let (Some(first), None) = (up.next(), up.next()) {
            if (first as u32) <= 0xFFFF {
                return first as u16;
            }
        }
    }
    ch
}

/// Convert a single Unicode BMP character to CP-1252 (Windows-1252) ANSI byte.
pub fn wch_to_cp1252(wch: u16) -> u8 {
    match wch {
        0x0000..=0x007F | 0x00A0..=0x00FF => wch as u8,
        0x20AC => 0x80,
        0x201A => 0x82,
        0x0192 => 0x83,
        0x201E => 0x84,
        0x2026 => 0x85,
        0x2020 => 0x86,
        0x2021 => 0x87,
        0x02C6 => 0x88,
        0x2030 => 0x89,
        0x0160 => 0x8A,
        0x2039 => 0x8B,
        0x0152 => 0x8C,
        0x017D => 0x8E,
        0x2018 => 0x91,
        0x2019 => 0x92,
        0x201C => 0x93,
        0x201D => 0x94,
        0x2022 => 0x95,
        0x2013 => 0x96,
        0x2014 => 0x97,
        0x02DC => 0x98,
        0x2122 => 0x99,
        0x0161 => 0x9A,
        0x203A => 0x9B,
        0x0153 => 0x9C,
        0x017E => 0x9E,
        0x0178 => 0x9F,
        _ => b'?',
    }
}

/// Convert a single CP-1252 (Windows-1252) ANSI byte to Unicode BMP `WCHAR`.
pub fn cp1252_to_wch(b: u8) -> u16 {
    match b {
        0x80 => 0x20AC,
        0x82 => 0x201A,
        0x83 => 0x0192,
        0x84 => 0x201E,
        0x85 => 0x2026,
        0x86 => 0x2020,
        0x87 => 0x2021,
        0x88 => 0x02C6,
        0x89 => 0x2030,
        0x8A => 0x0160,
        0x8B => 0x2039,
        0x8C => 0x0152,
        0x8E => 0x017D,
        0x91 => 0x2018,
        0x92 => 0x2019,
        0x93 => 0x201C,
        0x94 => 0x201D,
        0x95 => 0x2022,
        0x96 => 0x2013,
        0x97 => 0x2014,
        0x98 => 0x02DC,
        0x99 => 0x2122,
        0x9A => 0x0161,
        0x9B => 0x203A,
        0x9C => 0x0153,
        0x9E => 0x017E,
        0x9F => 0x0178,
        _ => b as u16,
    }
}

/// Normalize macOS control/private characters returned by `UCKeyTranslate`.
fn normalize_mac_single_char(vk: u32, ch: u16) -> Option<u16> {
    match ch {
        0xF700..=0xF8FF => None,
        0x03 => Some(0x0D),
        0x19 => Some(0x09),
        0x7F if vk == VK_BACK as u32 => Some(0x08),
        c => Some(c),
    }
}

/// Fallback US-layout unshifted character table for `MAPVK_VK_TO_CHAR`.
/// Based on Wine 11.23 dlls/win32u/input.c `kbdus_tables` (LGPL-2.1-or-later).
fn kbdus_vk_to_char(code: u32) -> u32 {
    if code >= 0x100 {
        return 0;
    }
    match code as u8 {
        b'A'..=b'Z' => code,
        VK_CANCEL => 0x03,
        0xE2 => b'\\' as u32, // VK_OEM_102
        _ => match us_char(code, false, false) {
            Some(c) if (b'a' as u16..=b'z' as u16).contains(&c) => (c - 32) as u32,
            Some(c) => c as u32,
            None => 0,
        },
    }
}

/// Complete `MapVirtualKeyW` / `MapVirtualKeyExW` across all 5 `MAPVK_*` modes.
/// Based on Wine 11.23 dlls/win32u/input.c `NtUserMapVirtualKeyEx` and
/// dlls/winemac.drv/keyboard.c `macdrv_MapVirtualKeyEx` (LGPL-2.1-or-later).
pub fn map_virtual_key(code: u32, ty: u32) -> u32 {
    match ty {
        MAPVK_VK_TO_VSC | MAPVK_VK_TO_VSC_EX => {
            if code >= 0x100 || code == 0 {
                return 0;
            }
            let target = match code as u8 {
                VK_SHIFT => VK_LSHIFT,
                VK_CONTROL => VK_LCONTROL,
                VK_MENU => VK_LMENU,
                VK_NUMPAD0 => VK_INSERT,
                VK_NUMPAD1 => VK_END,
                VK_NUMPAD2 => VK_DOWN,
                VK_NUMPAD3 => VK_NEXT,
                VK_NUMPAD4 => VK_LEFT,
                VK_NUMPAD5 => VK_CLEAR,
                VK_NUMPAD6 => VK_RIGHT,
                VK_NUMPAD7 => VK_HOME,
                VK_NUMPAD8 => VK_UP,
                VK_NUMPAD9 => VK_PRIOR,
                VK_DECIMAL => VK_DELETE,
                vk => vk,
            };
            let mut found = 0x300u32;
            for idx in 0..0x300u32 {
                if vsc2vk_at(idx) == target {
                    found = idx;
                    break;
                }
            }
            if found >= 0x300 {
                return 0;
            }
            if ty == MAPVK_VK_TO_VSC {
                if found >= 0x200 { 0 } else { found & 0xFF }
            } else if found >= 0x100 {
                found + 0xDF00
            } else {
                found
            }
        }
        MAPVK_VSC_TO_VK | MAPVK_VSC_TO_VK_EX => {
            let idx = if (code & 0xFF00) == 0xE000 || (code & 0xFF00) == 0xE100 {
                code - 0xDF00
            } else if code < 0x100 {
                code
            } else {
                return 0;
            };
            let mut vk = vsc2vk_at(idx);
            if ty == MAPVK_VSC_TO_VK {
                vk = match vk {
                    VK_LSHIFT | VK_RSHIFT => VK_SHIFT,
                    VK_LCONTROL | VK_RCONTROL => VK_CONTROL,
                    VK_LMENU | VK_RMENU => VK_MENU,
                    other => other,
                };
            }
            vk as u32
        }
        MAPVK_VK_TO_CHAR => {
            if code >= 0x100 {
                return 0;
            }
            let vk = code as u8;
            if (VK_PRIOR..=VK_HELP).contains(&vk) || (VK_F1..=VK_F24).contains(&vk) {
                return 0;
            }
            // Fixed control / numpad VKs always map layout-independently.
            if vk == VK_CANCEL
                || matches!(vk, VK_BACK | VK_TAB | VK_RETURN | VK_ESCAPE | 0x20)
                || (VK_NUMPAD0..=VK_DIVIDE).contains(&vk)
            {
                return kbdus_vk_to_char(code);
            }
            if !is_character_vk(code) {
                return 0;
            }
            // Query the active macOS 'uchr' layout so non-ASCII keys (e.g. AZERTY 2/'é' -> 'É')
            // and dead keys (bit 31 = 0x8000_0000) match Windows and Wine bug #60542.
            if let Some(mac) = vk_to_mac(code, 0) {
                let mut dead_state = 0u32;
                match crate::macos::keyboard::translate_key(
                    mac,
                    false,
                    false,
                    false,
                    false,
                    true,
                    &mut dead_state,
                ) {
                    crate::macos::keyboard::TranslateOutcome::Chars(chars) => {
                        if let Some(c) = chars.first().copied().and_then(|u| normalize_mac_single_char(code, u)) {
                            return upcase_wch(c) as u32;
                        }
                        return 0;
                    }
                    crate::macos::keyboard::TranslateOutcome::DeadKey(chars) => {
                        if let Some(c) = chars.first().copied().and_then(|u| normalize_mac_single_char(code, u)) {
                            return (upcase_wch(c) as u32) | 0x8000_0000;
                        }
                        return 0;
                    }
                    crate::macos::keyboard::TranslateOutcome::None => return 0,
                    crate::macos::keyboard::TranslateOutcome::Unavailable => {}
                }
            }
            kbdus_vk_to_char(code)
        }
        _ => 0,
    }
}

/// ANSI variant (`MapVirtualKeyA` / `MapVirtualKeyExA`): converts `MAPVK_VK_TO_CHAR`
/// BMP code units to CP-1252 while preserving the dead-key bit `0x8000_0000`.
/// Based on Wine 11.23 dlls/user32/input.c `MapVirtualKeyExA` (LGPL-2.1-or-later).
pub fn map_virtual_key_ansi(code: u32, ty: u32) -> u32 {
    let ret = map_virtual_key(code, ty);
    if ty == MAPVK_VK_TO_CHAR && ret != 0 {
        let dead_bit = ret & 0x8000_0000;
        let wch = (ret & 0xFFFF) as u16;
        if wch == 0 {
            return 0;
        }
        dead_bit | (wch_to_cp1252(wch) as u32)
    } else {
        ret
    }
}

/// Wine 11.23 US layout `vk_to_wchars*` tables for `VkKeyScan[Ex]A/W`.
/// Each entry maps `(vk, [base, shift, ctrl, shift_ctrl])` (`0xF000` = `WCH_NONE`).
/// Based on Wine 11.23 dlls/win32u/input.c `kbdus_tables` + `kbd_tables_wchar_to_vkey` (LGPL-2.1-or-later).
const WCH_NONE: u16 = 0xF000;
static VK_TO_WCHARS_US: &[(u8, [u16; 4])] = &[
    // vk_to_wchars3
    (0xDB, [b'[' as u16,  b'{' as u16, 0x001B,   WCH_NONE]), // VK_OEM_4
    (0xDD, [b']' as u16,  b'}' as u16, 0x001D,   WCH_NONE]), // VK_OEM_6
    (0xDC, [b'\\' as u16, b'|' as u16, 0x001C,   WCH_NONE]), // VK_OEM_5
    (0xE2, [b'\\' as u16, b'|' as u16, 0x001C,   WCH_NONE]), // VK_OEM_102
    (VK_BACK,   [0x0008,  0x0008,      0x007F,   WCH_NONE]),
    (VK_ESCAPE, [0x001B,  0x001B,      0x001B,   WCH_NONE]),
    (VK_RETURN, [0x000D,  0x000D,      0x000A,   WCH_NONE]),
    (0x20,      [b' ' as u16, b' ' as u16, b' ' as u16, WCH_NONE]),
    (VK_CANCEL, [0x0003,  0x0003,      0x0003,   WCH_NONE]),
    // vk_to_wchars4
    (b'2', [b'2' as u16, b'@' as u16, WCH_NONE, 0x0000]),
    (b'6', [b'6' as u16, b'^' as u16, WCH_NONE, 0x001E]),
    (0xBD, [b'-' as u16, b'_' as u16, WCH_NONE, 0x001F]), // VK_OEM_MINUS
    // vk_to_wchars2
    (0xC0, [b'`' as u16, b'~' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_3
    (b'1', [b'1' as u16, b'!' as u16, WCH_NONE, WCH_NONE]),
    (b'3', [b'3' as u16, b'#' as u16, WCH_NONE, WCH_NONE]),
    (b'4', [b'4' as u16, b'$' as u16, WCH_NONE, WCH_NONE]),
    (b'5', [b'5' as u16, b'%' as u16, WCH_NONE, WCH_NONE]),
    (b'7', [b'7' as u16, b'&' as u16, WCH_NONE, WCH_NONE]),
    (b'8', [b'8' as u16, b'*' as u16, WCH_NONE, WCH_NONE]),
    (b'9', [b'9' as u16, b'(' as u16, WCH_NONE, WCH_NONE]),
    (b'0', [b'0' as u16, b')' as u16, WCH_NONE, WCH_NONE]),
    (0xBB, [b'=' as u16, b'+' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_PLUS
    (b'Q', [b'q' as u16, b'Q' as u16, WCH_NONE, WCH_NONE]),
    (b'W', [b'w' as u16, b'W' as u16, WCH_NONE, WCH_NONE]),
    (b'E', [b'e' as u16, b'E' as u16, WCH_NONE, WCH_NONE]),
    (b'R', [b'r' as u16, b'R' as u16, WCH_NONE, WCH_NONE]),
    (b'T', [b't' as u16, b'T' as u16, WCH_NONE, WCH_NONE]),
    (b'Y', [b'y' as u16, b'Y' as u16, WCH_NONE, WCH_NONE]),
    (b'U', [b'u' as u16, b'U' as u16, WCH_NONE, WCH_NONE]),
    (b'I', [b'i' as u16, b'I' as u16, WCH_NONE, WCH_NONE]),
    (b'O', [b'o' as u16, b'O' as u16, WCH_NONE, WCH_NONE]),
    (b'P', [b'p' as u16, b'P' as u16, WCH_NONE, WCH_NONE]),
    (b'A', [b'a' as u16, b'A' as u16, WCH_NONE, WCH_NONE]),
    (b'S', [b's' as u16, b'S' as u16, WCH_NONE, WCH_NONE]),
    (b'D', [b'd' as u16, b'D' as u16, WCH_NONE, WCH_NONE]),
    (b'F', [b'f' as u16, b'F' as u16, WCH_NONE, WCH_NONE]),
    (b'G', [b'g' as u16, b'G' as u16, WCH_NONE, WCH_NONE]),
    (b'H', [b'h' as u16, b'H' as u16, WCH_NONE, WCH_NONE]),
    (b'J', [b'j' as u16, b'J' as u16, WCH_NONE, WCH_NONE]),
    (b'K', [b'k' as u16, b'K' as u16, WCH_NONE, WCH_NONE]),
    (b'L', [b'l' as u16, b'L' as u16, WCH_NONE, WCH_NONE]),
    (0xBA, [b';' as u16, b':' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_1
    (0xDE, [b'\'' as u16, b'"' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_7
    (b'Z', [b'z' as u16, b'Z' as u16, WCH_NONE, WCH_NONE]),
    (b'X', [b'x' as u16, b'X' as u16, WCH_NONE, WCH_NONE]),
    (b'C', [b'c' as u16, b'C' as u16, WCH_NONE, WCH_NONE]),
    (b'V', [b'v' as u16, b'V' as u16, WCH_NONE, WCH_NONE]),
    (b'B', [b'b' as u16, b'B' as u16, WCH_NONE, WCH_NONE]),
    (b'N', [b'n' as u16, b'N' as u16, WCH_NONE, WCH_NONE]),
    (b'M', [b'm' as u16, b'M' as u16, WCH_NONE, WCH_NONE]),
    (0xBC, [b',' as u16, b'<' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_COMMA
    (0xBE, [b'.' as u16, b'>' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_PERIOD
    (0xBF, [b'/' as u16, b'?' as u16, WCH_NONE, WCH_NONE]), // VK_OEM_2
    (VK_DECIMAL,  [b'.' as u16, b'.' as u16, WCH_NONE, WCH_NONE]),
    (VK_TAB,      [b'\t' as u16, b'\t' as u16, WCH_NONE, WCH_NONE]),
    (VK_ADD,      [b'+' as u16, b'+' as u16, WCH_NONE, WCH_NONE]),
    (VK_DIVIDE,   [b'/' as u16, b'/' as u16, WCH_NONE, WCH_NONE]),
    (VK_MULTIPLY, [b'*' as u16, b'*' as u16, WCH_NONE, WCH_NONE]),
    (VK_SUBTRACT, [b'-' as u16, b'-' as u16, WCH_NONE, WCH_NONE]),
    // vk_to_wchars1
    (VK_NUMPAD0, [b'0' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD1, [b'1' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD2, [b'2' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD3, [b'3' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD4, [b'4' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD5, [b'5' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD6, [b'6' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD7, [b'7' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD8, [b'8' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
    (VK_NUMPAD9, [b'9' as u16, WCH_NONE, WCH_NONE, WCH_NONE]),
];

/// Map a UTF-16 character to `(shift_state << 8) | vk`, or `-1` if unmapped.
/// Uses the active macOS `'uchr'` layout for printable characters when loaded,
/// falling back to Wine 11.23's US `kbdus_tables` (`kbd_tables_wchar_to_vkey`).
/// Based on Wine 11.23 dlls/win32u/input.c (LGPL-2.1-or-later).
pub fn vk_key_scan(wch: u16) -> i16 {
    if wch == 0x001B {
        return VK_ESCAPE as i16;
    }

    // For printable characters, probe the active macOS 'uchr' keyboard layout first
    // so non-US layouts (e.g. AZERTY 'é', QWERTZ 'ä'/'ß') map to their real VK & shift state.
    if wch >= 0x0020 && wch != 0x007F {
        // Modifier combinations in Windows preference order:
        // (shift, option/AltGr, win_mod_bits)
        // Windows AltGr is reported as Ctrl+Alt = 0x06.
        const COMBOS: &[(bool, bool, u16)] = &[
            (false, false, 0x00),
            (true, false, 0x01),
            (false, true, 0x06),
            (true, true, 0x07),
        ];
        let mut layout_available = true;
        for &(shift, option, mod_bits) in COMBOS {
            for k in KEYS {
                if !is_character_vk(k.vk as u32) || (VK_NUMPAD0..=VK_DIVIDE).contains(&k.vk) {
                    continue;
                }
                let mut dead = 0u32;
                match crate::macos::keyboard::translate_key(
                    k.mac,
                    shift,
                    false,
                    option,
                    false,
                    true,
                    &mut dead,
                ) {
                    crate::macos::keyboard::TranslateOutcome::Chars(chars) => {
                        if chars.len() == 1 && chars[0] == wch {
                            return ((mod_bits << 8) | (k.vk as u16)) as i16;
                        }
                    }
                    crate::macos::keyboard::TranslateOutcome::Unavailable => {
                        layout_available = false;
                        break;
                    }
                    _ => {}
                }
            }
            if !layout_available {
                break;
            }
        }
        if layout_available {
            // Character wasn't found on the active non-ASCII/host layout; check if it's
            // a numpad / fixed key or unmapped.
            if wch >= 0x0080 {
                return -1;
            }
        }
    }

    // Static US layout table (matches Wine 11.23 `kbd_tables_wchar_to_vkey`).
    for &(vk, wchs) in VK_TO_WCHARS_US {
        for (mod_num, &c) in wchs.iter().enumerate() {
            if c == WCH_NONE || c != wch {
                continue;
            }
            // mod_num: 0 = none, 1 = Shift (1), 2 = Ctrl (2), 3 = Shift+Ctrl (3).
            return (((mod_num as u16) << 8) | (vk as u16)) as i16;
        }
    }
    if (0x0001..=0x001A).contains(&wch) {
        return (0x0200u16 | (b'A' as u16 + wch - 1)) as i16;
    }
    -1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps() {
        assert_eq!(map_virtual_key(b'A' as u32, MAPVK_VK_TO_VSC), 0x1E);
        assert_eq!(map_virtual_key(0x1E, MAPVK_VSC_TO_VK), b'A' as u32);
        assert_eq!(map_virtual_key(0xE01D, MAPVK_VSC_TO_VK_EX), VK_RCONTROL as u32);
        assert_eq!(map_virtual_key(0x1D, MAPVK_VSC_TO_VK_EX), VK_LCONTROL as u32);
        assert_eq!(map_virtual_key(0xE01D, MAPVK_VSC_TO_VK), VK_CONTROL as u32);
        assert_eq!(map_virtual_key(0x2A, MAPVK_VSC_TO_VK_EX), VK_LSHIFT as u32);
        assert_eq!(map_virtual_key(0x36, MAPVK_VSC_TO_VK_EX), VK_RSHIFT as u32);
        assert_eq!(map_virtual_key(0x36, MAPVK_VSC_TO_VK), VK_SHIFT as u32);
        assert_eq!(map_virtual_key(0xE038, MAPVK_VSC_TO_VK_EX), VK_RMENU as u32);
        assert_eq!(map_virtual_key(0x38, MAPVK_VSC_TO_VK_EX), VK_LMENU as u32);
        assert_eq!(map_virtual_key(0xE11D, MAPVK_VSC_TO_VK_EX), VK_PAUSE as u32);
        assert_eq!(map_virtual_key(0xE046, MAPVK_VSC_TO_VK_EX), VK_CANCEL as u32);
        assert_eq!(map_virtual_key(0xE037, MAPVK_VSC_TO_VK_EX), VK_SNAPSHOT as u32);
        assert_eq!(map_virtual_key(0x37, MAPVK_VSC_TO_VK_EX), VK_MULTIPLY as u32);
        assert_eq!(map_virtual_key(0x45, MAPVK_VSC_TO_VK_EX), VK_NUMLOCK as u32);
        assert_eq!(map_virtual_key(0x46, MAPVK_VSC_TO_VK_EX), VK_SCROLL as u32);
        // Invalid high-byte scan prefixes must return 0 (Wine test_key_map).
        assert_eq!(map_virtual_key(0x011D, MAPVK_VSC_TO_VK_EX), 0);
        assert_eq!(map_virtual_key(0x021D, MAPVK_VSC_TO_VK_EX), 0);
        assert_eq!(map_virtual_key(0xE045, MAPVK_VSC_TO_VK_EX), 0);
        assert_eq!(map_virtual_key(0xE136, MAPVK_VSC_TO_VK_EX), 0);

        // MAPVK_VK_TO_VSC vs MAPVK_VK_TO_VSC_EX
        assert_eq!(map_virtual_key(VK_RCONTROL as u32, MAPVK_VK_TO_VSC), 0x1D);
        assert_eq!(map_virtual_key(VK_RCONTROL as u32, MAPVK_VK_TO_VSC_EX), 0xE01D);
        assert_eq!(map_virtual_key(VK_RMENU as u32, MAPVK_VK_TO_VSC), 0x38);
        assert_eq!(map_virtual_key(VK_RMENU as u32, MAPVK_VK_TO_VSC_EX), 0xE038);
        assert_eq!(map_virtual_key(VK_RSHIFT as u32, MAPVK_VK_TO_VSC_EX), 0x36);
        assert_eq!(map_virtual_key(VK_PAUSE as u32, MAPVK_VK_TO_VSC), 0);
        assert_eq!(map_virtual_key(VK_PAUSE as u32, MAPVK_VK_TO_VSC_EX), 0xE11D);
        assert_eq!(map_virtual_key(VK_CANCEL as u32, MAPVK_VK_TO_VSC_EX), 0xE046);
        assert_eq!(map_virtual_key(VK_SNAPSHOT as u32, MAPVK_VK_TO_VSC_EX), 0x54);
        assert_eq!(map_virtual_key(VK_UP as u32, MAPVK_VK_TO_VSC_EX), 0x48);
        assert_eq!(map_virtual_key(VK_NUMPAD8 as u32, MAPVK_VK_TO_VSC), 0x48);
        assert_eq!(map_virtual_key(0x48, MAPVK_VSC_TO_VK), VK_UP as u32);
        assert_eq!(map_virtual_key(VK_DIVIDE as u32, MAPVK_VK_TO_VSC_EX), 0xE035);
        assert_eq!(map_virtual_key(VK_LWIN as u32, MAPVK_VK_TO_VSC_EX), 0xE05B);

        assert_eq!(map_virtual_key(b'A' as u32, MAPVK_VK_TO_CHAR), b'A' as u32);
        assert_eq!(us_char(b'1' as u32, true, false), Some(b'!' as u16));
        let mut seen = std::collections::HashSet::new();
        for k in KEYS {
            assert!(seen.insert(k.mac), "duplicate mac code {:#x}", k.mac);
        }
    }

    #[test]
    fn vk_key_scan_covers_ascii_punctuation_controls_and_unmapped() {
        crate::macos::keyboard::with_test_layout(None, || {
            assert_eq!(vk_key_scan(b'a' as u16), b'A' as i16);
            assert_eq!(vk_key_scan(b'A' as u16), (b'A' as i16) | 0x0100);
            assert_eq!(vk_key_scan(b'!' as u16), (b'1' as i16) | 0x0100);
            assert_eq!(vk_key_scan(b'@' as u16), (b'2' as i16) | 0x0100);
            assert_eq!(vk_key_scan(b'-' as u16), 0x00BD);
            assert_eq!(vk_key_scan(b'_' as u16), 0x01BD);
            assert_eq!(vk_key_scan(b';' as u16), 0x00BA);
            assert_eq!(vk_key_scan(b':' as u16), 0x01BA);
            assert_eq!(vk_key_scan(b'[' as u16), 0x00DB);
            assert_eq!(vk_key_scan(b'{' as u16), 0x01DB);
            assert_eq!(vk_key_scan(0x001B), VK_ESCAPE as i16);
            assert_eq!(vk_key_scan(0x0001), 0x0200 | (b'A' as i16)); // Ctrl+A
            assert_eq!(vk_key_scan(0x001A), 0x0200 | (b'Z' as i16)); // Ctrl+Z
            assert_eq!(vk_key_scan(0x000A), 0x0200 | (VK_RETURN as i16)); // Ctrl+Enter
            assert_eq!(vk_key_scan(0x007F), 0x0200 | (VK_BACK as i16)); // Ctrl+Backspace
            assert_eq!(vk_key_scan(0x0000), 0x0300 | (b'2' as i16)); // Ctrl+Shift+2
            // Non-ASCII character must NOT wrap via `ch as u8` (0x0141 != 'A')!
            assert_eq!(vk_key_scan(0x0141), -1);
            assert_eq!(vk_key_scan(0x00E9), -1);
        });
    }
}
