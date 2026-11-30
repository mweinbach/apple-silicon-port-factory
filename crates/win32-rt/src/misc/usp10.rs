// Ported from Wine 11.23 dlls/usp10/ and dlls/gdi32/uniscribe/ (LGPL-2.1-or-later)
//! usp10.dll: Uniscribe text itemization, Bidi level resolution & reordering,
//! script shaping (Latin/RTL/Arabic contextual joining/diacritics/mirroring),
//! glyph placement, caret & hit-testing (`ScriptCPtoX`/`ScriptXtoCP`),
//! line/word breaking, and `ScriptString*` high-level text analysis & GDI output.

use crate::misc::gdi32::{self, SIZE, TEXTMETRICW};
use crate::strings;
use crate::types::*;
use crate::user32::RECT;
use crate::va::win64_varargs_thunk;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Struct Layouts (<usp10.h>)
// ---------------------------------------------------------------------------

pub const E_PENDING: HRESULT = 0x8000_000Au32 as i32;
pub const USP_E_SCRIPT_NOT_IN_FONT: HRESULT = 0x8004_0200u32 as i32;

pub const SSA_PASSWORD: u32 = 0x0000_0001;
pub const SSA_TAB: u32 = 0x0000_0002;
pub const SSA_CLIP: u32 = 0x0000_0004;
pub const SSA_FIT: u32 = 0x0000_0008;
pub const SSA_FALLBACK: u32 = 0x0000_0020;
pub const SSA_BREAK: u32 = 0x0000_0040;
pub const SSA_GLYPHS: u32 = 0x0000_0080;
pub const SSA_RTL: u32 = 0x0000_0100;
pub const SSA_HOTKEY: u32 = 0x0000_0400;
pub const SSA_HIDEHOTKEY: u32 = 0x0000_2000;
pub const SSA_LAYOUTRTL: u32 = 0x2000_0000;

pub const SIC_COMPLEX: u32 = 1;
pub const SIC_ASCIIDIGIT: u32 = 2;
pub const SIC_NEUTRAL: u32 = 4;

pub const SGCM_RTL: u32 = 0x0000_0001;

pub const SCRIPT_DIGITSUBSTITUTE_CONTEXT: u32 = 0;
pub const SCRIPT_DIGITSUBSTITUTE_NONE: u32 = 1;
pub const SCRIPT_DIGITSUBSTITUTE_NATIONAL: u32 = 2;
pub const SCRIPT_DIGITSUBSTITUTE_TRADITIONAL: u32 = 3;

pub const SCRIPT_UNDEFINED: u16 = 0;

pub const SCRIPT_JUSTIFY_NONE: u16 = 0;
pub const SCRIPT_JUSTIFY_ARABIC_BLANK: u16 = 1;
pub const SCRIPT_JUSTIFY_CHARACTER: u16 = 2;
pub const SCRIPT_JUSTIFY_BLANK: u16 = 4;
pub const SCRIPT_JUSTIFY_ARABIC_NORMAL: u16 = 7;

#[inline]
const fn ot_tag(b: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*b)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_CONTROL {
    pub bits: u32,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_CONTROL>() == 4);

impl SCRIPT_CONTROL {
    #[inline]
    pub fn default_lang(self) -> u16 {
        (self.bits & 0xFFFF) as u16
    }
    #[inline]
    pub fn set_default_lang(&mut self, v: u16) {
        self.bits = (self.bits & !0xFFFF) | (v as u32);
    }
    #[inline]
    pub fn context_digits(self) -> bool {
        (self.bits & (1 << 16)) != 0
    }
    #[inline]
    pub fn set_context_digits(&mut self, v: bool) {
        if v {
            self.bits |= 1 << 16;
        } else {
            self.bits &= !(1 << 16);
        }
    }
    #[inline]
    pub fn neutral_override(self) -> bool {
        (self.bits & (1 << 21)) != 0
    }
    #[inline]
    pub fn numeric_override(self) -> bool {
        (self.bits & (1 << 22)) != 0
    }
    #[inline]
    pub fn merge_neutral_items(self) -> bool {
        (self.bits & (1 << 24)) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_STATE {
    pub bits: u16,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_STATE>() == 2);

impl SCRIPT_STATE {
    #[inline]
    pub fn bidi_level(self) -> u8 {
        (self.bits & 0x1F) as u8
    }
    #[inline]
    pub fn set_bidi_level(&mut self, level: u8) {
        self.bits = (self.bits & !0x1F) | ((level & 0x1F) as u16);
    }
    #[inline]
    pub fn override_direction(self) -> bool {
        (self.bits & (1 << 5)) != 0
    }
    #[inline]
    pub fn inhibit_sym_swap(self) -> bool {
        (self.bits & (1 << 6)) != 0
    }
    #[inline]
    pub fn digit_substitute(self) -> bool {
        (self.bits & (1 << 8)) != 0
    }
    #[inline]
    pub fn set_digit_substitute(&mut self, v: bool) {
        if v {
            self.bits |= 1 << 8;
        } else {
            self.bits &= !(1 << 8);
        }
    }
    #[inline]
    pub fn arabic_num_context(self) -> bool {
        (self.bits & (1 << 11)) != 0
    }
    #[inline]
    pub fn set_arabic_num_context(&mut self, v: bool) {
        if v {
            self.bits |= 1 << 11;
        } else {
            self.bits &= !(1 << 11);
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_ANALYSIS {
    pub word0: u16,
    pub s: SCRIPT_STATE,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_ANALYSIS>() == 4);

impl SCRIPT_ANALYSIS {
    #[inline]
    pub fn script(self) -> u16 {
        self.word0 & 0x03FF
    }
    #[inline]
    pub fn set_script(&mut self, id: u16) {
        self.word0 = (self.word0 & !0x03FF) | (id & 0x03FF);
    }
    #[inline]
    pub fn f_rtl(self) -> bool {
        (self.word0 & (1 << 10)) != 0
    }
    #[inline]
    pub fn set_f_rtl(&mut self, v: bool) {
        if v {
            self.word0 |= 1 << 10;
        } else {
            self.word0 &= !(1 << 10);
        }
    }
    #[inline]
    pub fn f_layout_rtl(self) -> bool {
        (self.word0 & (1 << 11)) != 0
    }
    #[inline]
    pub fn set_f_layout_rtl(&mut self, v: bool) {
        if v {
            self.word0 |= 1 << 11;
        } else {
            self.word0 &= !(1 << 11);
        }
    }
    #[inline]
    pub fn f_logical_order(self) -> bool {
        (self.word0 & (1 << 14)) != 0
    }
    #[inline]
    pub fn f_no_glyph_index(self) -> bool {
        (self.word0 & (1 << 15)) != 0
    }
    #[inline]
    pub fn set_f_no_glyph_index(&mut self, v: bool) {
        if v {
            self.word0 |= 1 << 15;
        } else {
            self.word0 &= !(1 << 15);
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_ITEM {
    pub i_char_pos: i32,
    pub a: SCRIPT_ANALYSIS,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_ITEM>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_PROPERTIES {
    pub word0: u32,
    pub word1: u32,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_PROPERTIES>() == 8);

impl SCRIPT_PROPERTIES {
    const fn new(
        langid: u16,
        numeric: bool,
        complex: bool,
        word_break: bool,
        caret_info: bool,
        charset: u8,
        control: bool,
        pua: bool,
        char_justify: bool,
        cdm: bool,
        ambiguous: bool,
        cluster_varies: bool,
    ) -> Self {
        let mut w0: u32 = langid as u32;
        if numeric { w0 |= 1 << 16; }
        if complex { w0 |= 1 << 17; }
        if word_break { w0 |= 1 << 18; }
        if caret_info { w0 |= 1 << 19; }
        w0 |= (charset as u32) << 20;
        if control { w0 |= 1 << 28; }
        if pua { w0 |= 1 << 29; }
        if char_justify { w0 |= 1 << 30; }
        let mut w1: u32 = 0;
        if cdm { w1 |= 1 << 1; }
        if ambiguous { w1 |= 1 << 2; }
        if cluster_varies { w1 |= 1 << 3; }
        Self { word0: w0, word1: w1 }
    }

    #[inline]
    pub fn is_complex(self) -> bool {
        (self.word0 & (1 << 17)) != 0
    }
    #[inline]
    pub fn is_numeric(self) -> bool {
        (self.word0 & (1 << 16)) != 0
    }
    #[inline]
    pub fn needs_caret_info(self) -> bool {
        (self.word0 & (1 << 19)) != 0
    }
    #[inline]
    pub fn needs_char_justify(self) -> bool {
        (self.word0 & (1 << 30)) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_DIGITSUBSTITUTE {
    pub langs: u32, // NationalDigitLanguage:16 | TraditionalDigitLanguage:16
    pub substitute: u32, // DigitSubstitute:8
    pub dw_reserved: u32,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_DIGITSUBSTITUTE>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_FONTPROPERTIES {
    pub c_bytes: i32,
    pub wg_blank: u16,
    pub wg_default: u16,
    pub wg_invalid: u16,
    pub wg_kashida: u16,
    pub i_kashida_width: i32,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_FONTPROPERTIES>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_VISATTR {
    pub bits: u16,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_VISATTR>() == 2);

impl SCRIPT_VISATTR {
    #[inline]
    pub fn new(justification: u16, cluster_start: bool, diacritic: bool, zero_width: bool) -> Self {
        let mut b = justification & 0x0F;
        if cluster_start { b |= 1 << 4; }
        if diacritic { b |= 1 << 5; }
        if zero_width { b |= 1 << 6; }
        Self { bits: b }
    }
    #[inline]
    pub fn justification(self) -> u16 {
        self.bits & 0x0F
    }
    #[inline]
    pub fn f_cluster_start(self) -> bool {
        (self.bits & (1 << 4)) != 0
    }
    #[inline]
    pub fn f_diacritic(self) -> bool {
        (self.bits & (1 << 5)) != 0
    }
    #[inline]
    pub fn f_zero_width(self) -> bool {
        (self.bits & (1 << 6)) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_LOGATTR {
    pub bits: u8,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_LOGATTR>() == 1);

impl SCRIPT_LOGATTR {
    #[inline]
    pub fn new(soft_break: bool, white_space: bool, char_stop: bool, word_stop: bool, invalid: bool) -> Self {
        let mut b = 0u8;
        if soft_break { b |= 1 << 0; }
        if white_space { b |= 1 << 1; }
        if char_stop { b |= 1 << 2; }
        if word_stop { b |= 1 << 3; }
        if invalid { b |= 1 << 4; }
        Self { bits: b }
    }
    #[inline]
    pub fn f_soft_break(self) -> bool {
        (self.bits & 1) != 0
    }
    #[inline]
    pub fn f_white_space(self) -> bool {
        (self.bits & 2) != 0
    }
    #[inline]
    pub fn f_char_stop(self) -> bool {
        (self.bits & 4) != 0
    }
    #[inline]
    pub fn f_word_stop(self) -> bool {
        (self.bits & 8) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GOFFSET {
    pub du: i32,
    pub dv: i32,
}
const _: () = assert!(std::mem::size_of::<GOFFSET>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ABC {
    pub abc_a: i32,
    pub abc_b: u32,
    pub abc_c: i32,
}
const _: () = assert!(std::mem::size_of::<ABC>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_GLYPHPROP {
    pub sva: SCRIPT_VISATTR,
    pub reserved: u16,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_GLYPHPROP>() == 4);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SCRIPT_CHARPROP {
    pub bits: u16,
}
const _: () = assert!(std::mem::size_of::<SCRIPT_CHARPROP>() == 2);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SCRIPT_TABDEF {
    pub c_tab_stops: i32,
    pub i_scale: i32,
    pub p_tab_stops: *const i32,
    pub i_tab_origin: i32,
}

// ---------------------------------------------------------------------------
// Script Table (matching Wine `usp10_script` enum)
// ---------------------------------------------------------------------------

const SCRIPT_LATIN: u16 = 1;
const SCRIPT_CR: u16 = 2;
const SCRIPT_NUMERIC: u16 = 3;
const SCRIPT_CONTROL: u16 = 4;
const SCRIPT_PUNCTUATION: u16 = 5;
const SCRIPT_ARABIC: u16 = 6;
const SCRIPT_ARABIC_NUMERIC: u16 = 7;
const SCRIPT_HEBREW: u16 = 8;
const SCRIPT_SYRIAC: u16 = 9;
const SCRIPT_PERSIAN: u16 = 10;
const SCRIPT_THAANA: u16 = 11;
const SCRIPT_GREEK: u16 = 12;
const SCRIPT_CYRILLIC: u16 = 13;
const SCRIPT_ARMENIAN: u16 = 14;
const SCRIPT_GEORGIAN: u16 = 15;
const SCRIPT_SINHALA: u16 = 16;
const SCRIPT_TIBETAN: u16 = 17;
const SCRIPT_THAI: u16 = 18;
const SCRIPT_LAO: u16 = 19;
const SCRIPT_DEVANAGARI: u16 = 20;
const SCRIPT_BENGALI: u16 = 21;
const SCRIPT_GURMUKHI: u16 = 22;
const SCRIPT_GUJARATI: u16 = 23;
const SCRIPT_ORIYA: u16 = 24;
const SCRIPT_TAMIL: u16 = 25;
const SCRIPT_TELUGU: u16 = 26;
const SCRIPT_KANNADA: u16 = 27;
const SCRIPT_MALAYALAM: u16 = 28;
const SCRIPT_DIACRITICAL: u16 = 29;
const SCRIPT_MYANMAR: u16 = 30;
const SCRIPT_KHMER: u16 = 31;
const SCRIPT_CJK_HAN: u16 = 32;
const SCRIPT_IDEOGRAPH: u16 = 33;
const SCRIPT_BOPOMOFO: u16 = 34;
const SCRIPT_KANA: u16 = 35;
const SCRIPT_HANGUL: u16 = 36;
const SCRIPT_ETHIOPIC: u16 = 37;
const SCRIPT_MONGOLIAN: u16 = 38;
const SCRIPT_CHEROKEE: u16 = 39;
const SCRIPT_BRAILLE: u16 = 40;
const SCRIPT_SURROGATES: u16 = 41;
const SCRIPT_PRIVATE: u16 = 42;

const ANSI_CHARSET: u8 = 0;
const DEFAULT_CHARSET: u8 = 1;
const SHIFTJIS_CHARSET: u8 = 128;
const HANGUL_CHARSET: u8 = 129;
const GB2312_CHARSET: u8 = 134;
const CHINESEBIG5_CHARSET: u8 = 136;
const GREEK_CHARSET: u8 = 161;
const HEBREW_CHARSET: u8 = 177;
const ARABIC_CHARSET: u8 = 178;
const RUSSIAN_CHARSET: u8 = 204;
const THAI_CHARSET: u8 = 222;

struct ScriptMeta {
    props: SCRIPT_PROPERTIES,
    ot_tag: u32,
}

static SCRIPT_TABLE: &[ScriptMeta] = &[
    // 0: Undefined
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, true, false), ot_tag: ot_tag(b"DFLT") },
    // 1: Latin
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0009, false, false, false, false, ANSI_CHARSET, false, false, false, false, true, false), ot_tag: ot_tag(b"latn") },
    // 2: CR
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, false, false, false, DEFAULT_CHARSET, true, false, false, false, true, false), ot_tag: ot_tag(b"DFLT") },
    // 3: Numeric
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0009, true, false, false, false, ANSI_CHARSET, false, false, false, false, true, false), ot_tag: ot_tag(b"latn") },
    // 4: Control
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, false, false, false, DEFAULT_CHARSET, true, false, false, false, true, false), ot_tag: ot_tag(b"DFLT") },
    // 5: Punctuation
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0009, false, false, false, false, ANSI_CHARSET, false, false, false, false, true, false), ot_tag: ot_tag(b"latn") },
    // 6: Arabic
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0001, false, true, false, false, ARABIC_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"arab") },
    // 7: Arabic Numeric
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0001, true, true, false, false, ARABIC_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"arab") },
    // 8: Hebrew
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x000D, false, true, false, true, HEBREW_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"hebr") },
    // 9: Syriac
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x005A, false, true, false, false, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"syrc") },
    // 10: Persian
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0029, true, true, false, false, ARABIC_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"arab") },
    // 11: Thaana
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0065, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"thaa") },
    // 12: Greek
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0008, false, false, false, false, GREEK_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"grek") },
    // 13: Cyrillic
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0019, false, false, false, false, RUSSIAN_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"cyrl") },
    // 14: Armenian
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x002B, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"armn") },
    // 15: Georgian
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0037, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"geor") },
    // 16: Sinhala
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x005B, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"sinh") },
    // 17: Tibetan
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0051, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"tibt") },
    // 18: Thai
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x001E, false, true, true, true, THAI_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"thai") },
    // 19: Lao
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0054, false, true, true, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"lao ") },
    // 20: Devanagari
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0039, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"deva") },
    // 21: Bengali
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0045, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"beng") },
    // 22: Gurmukhi
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0046, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"guru") },
    // 23: Gujarati
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0047, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"gujr") },
    // 24: Oriya
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0048, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"orya") },
    // 25: Tamil
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0049, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"taml") },
    // 26: Telugu
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x004A, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"telu") },
    // 27: Kannada
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x004B, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"knda") },
    // 28: Malayalam
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x004C, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"mlym") },
    // 29: Diacritical
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, true, false, false, DEFAULT_CHARSET, false, false, false, true, true, false), ot_tag: ot_tag(b"DFLT") },
    // 30: Myanmar
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0055, false, true, false, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"mymr") },
    // 31: Khmer
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0053, false, true, true, true, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"khmr") },
    // 32: CJK Han
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0004, false, false, false, false, GB2312_CHARSET, false, false, true, false, true, false), ot_tag: ot_tag(b"hani") },
    // 33: Ideograph
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0004, false, false, false, false, GB2312_CHARSET, false, false, true, false, true, false), ot_tag: ot_tag(b"hani") },
    // 34: Bopomofo
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0004, false, false, false, false, CHINESEBIG5_CHARSET, false, false, true, false, false, false), ot_tag: ot_tag(b"bopo") },
    // 35: Kana
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0011, false, false, false, false, SHIFTJIS_CHARSET, false, false, true, false, false, false), ot_tag: ot_tag(b"kana") },
    // 36: Hangul
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0012, false, false, false, false, HANGUL_CHARSET, false, false, true, false, false, false), ot_tag: ot_tag(b"hang") },
    // 37: Ethiopic
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x005E, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"ethi") },
    // 38: Mongolian
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x0050, false, true, false, false, DEFAULT_CHARSET, false, false, false, false, false, true), ot_tag: ot_tag(b"mong") },
    // 39: Cherokee
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0x005C, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"cher") },
    // 40: Braille
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, false, false, false, DEFAULT_CHARSET, false, false, false, false, false, false), ot_tag: ot_tag(b"brai") },
    // 41: Surrogates
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, true, false, false, DEFAULT_CHARSET, false, false, false, false, true, true), ot_tag: ot_tag(b"DFLT") },
    // 42: Private Use
    ScriptMeta { props: SCRIPT_PROPERTIES::new(0, false, false, false, false, DEFAULT_CHARSET, false, true, false, false, true, false), ot_tag: ot_tag(b"DFLT") },
];

struct PropPtrTable(Vec<usize>);
unsafe impl Sync for PropPtrTable {}

fn script_prop_ptrs() -> &'static [*const SCRIPT_PROPERTIES] {
    static TABLE: OnceLock<PropPtrTable> = OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let ptrs = SCRIPT_TABLE
            .iter()
            .map(|m| &m.props as *const SCRIPT_PROPERTIES as usize)
            .collect();
        PropPtrTable(ptrs)
    });
    unsafe {
        std::slice::from_raw_parts(t.0.as_ptr() as *const *const SCRIPT_PROPERTIES, t.0.len())
    }
}

fn script_props(id: u16) -> SCRIPT_PROPERTIES {
    SCRIPT_TABLE
        .get(id as usize)
        .map(|m| m.props)
        .unwrap_or_default()
}

fn script_ot_tag(id: u16) -> u32 {
    SCRIPT_TABLE
        .get(id as usize)
        .map(|m| m.ot_tag)
        .unwrap_or(ot_tag(b"DFLT"))
}

// ---------------------------------------------------------------------------
// Unicode Script, Bidi & Arabic Contextual Shaping Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BidiClass {
    L,   // Left-to-Right
    R,   // Right-to-Left (Hebrew)
    AL,  // Arabic Letter
    EN,  // European Number
    AN,  // Arabic Number
    ES,  // European Separator
    ET,  // European Terminator
    CS,  // Common Separator
    NSM, // Non-Spacing Mark
    BN,  // Boundary Neutral
    B,   // Paragraph Separator
    WS,  // Whitespace
    ON,  // Other Neutral
}

fn is_combining_mark(ch: u32) -> bool {
    matches!(
        ch,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06ED
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn is_zero_width_char(ch: u16) -> bool {
    matches!(
        ch,
        0x0000..=0x0008
            | 0x000B..=0x000C
            | 0x000E..=0x001F
            | 0x00AD
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
    ) || is_combining_mark(ch as u32)
}

fn bidi_class(ch: u16) -> BidiClass {
    match ch {
        0x000A | 0x000D | 0x001C..=0x001E | 0x0085 | 0x2029 => BidiClass::B,
        0x0009 | 0x000C | 0x0020 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x205F | 0x3000 => {
            BidiClass::WS
        }
        0x0000..=0x0008 | 0x000B | 0x000E..=0x001B | 0x007F..=0x0084 | 0x0086..=0x009F
        | 0x00AD | 0x200B..=0x200D | 0x2060..=0x206F | 0xFEFF => BidiClass::BN,
        0x0030..=0x0039 | 0x00B2..=0x00B3 | 0x00B9 => BidiClass::EN,
        0x002B | 0x002D => BidiClass::ES,
        0x0023..=0x0025 | 0x00A2..=0x00A5 | 0x00B0..=0x00B1 | 0x20A0..=0x20CF => BidiClass::ET,
        0x002C | 0x002E..=0x002F | 0x003A | 0x00A0 => BidiClass::CS,
        0x200E => BidiClass::L,
        0x200F => BidiClass::R,
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => {
            if is_combining_mark(ch as u32) {
                BidiClass::NSM
            } else {
                BidiClass::R
            }
        }
        0x0660..=0x0669 | 0x066B..=0x066C => BidiClass::AN,
        0x06F0..=0x06F9 => BidiClass::EN,
        0x0600..=0x07BF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFC => {
            if is_combining_mark(ch as u32) {
                BidiClass::NSM
            } else {
                BidiClass::AL
            }
        }
        _ if is_combining_mark(ch as u32) => BidiClass::NSM,
        0x0041..=0x005A
        | 0x0061..=0x007A
        | 0x00C0..=0x00D6
        | 0x00D8..=0x00F6
        | 0x00F8..=0x058F
        | 0x0900..=0x1FFF
        | 0x2E80..=0xD7FF
        | 0xE000..=0xFAFF
        | 0xFF21..=0xFF3A
        | 0xFF41..=0xFF5A => BidiClass::L,
        _ => BidiClass::ON,
    }
}

fn classify_script(ch: u16) -> u16 {
    match ch {
        0x000A | 0x000D => SCRIPT_CR,
        0x0000..=0x0009 | 0x000B..=0x000C | 0x000E..=0x001F | 0x007F..=0x009F => SCRIPT_CONTROL,
        0x0030..=0x0039 => SCRIPT_NUMERIC,
        0x0020..=0x002F | 0x003A..=0x0040 | 0x005B..=0x0060 | 0x007B..=0x007E => SCRIPT_PUNCTUATION,
        0x0041..=0x005A | 0x0061..=0x007A | 0x00A0..=0x02FF | 0x1D00..=0x1DBF | 0x1E00..=0x1EFF
        | 0x2000..=0x27FF | 0x2900..=0x2CFF | 0xA700..=0xA7FF | 0xFB00..=0xFB06 => SCRIPT_LATIN,
        0x0300..=0x036F | 0x1DC0..=0x1DFF => SCRIPT_DIACRITICAL,
        0x0370..=0x03FF | 0x1F00..=0x1FFF => SCRIPT_GREEK,
        0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => SCRIPT_CYRILLIC,
        0x0530..=0x058F | 0xFB13..=0xFB17 => SCRIPT_ARMENIAN,
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => SCRIPT_HEBREW,
        0x0660..=0x0669 => SCRIPT_ARABIC_NUMERIC,
        0x06F0..=0x06F9 => SCRIPT_PERSIAN,
        0x0600..=0x06EF | 0x06FA..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFF => SCRIPT_ARABIC,
        0x0700..=0x074F => SCRIPT_SYRIAC,
        0x0780..=0x07BF => SCRIPT_THAANA,
        0x0900..=0x097F | 0x1CD0..=0x1CFF | 0xA8E0..=0xA8FF => SCRIPT_DEVANAGARI,
        0x0980..=0x09FF => SCRIPT_BENGALI,
        0x0A00..=0x0A7F => SCRIPT_GURMUKHI,
        0x0A80..=0x0AFF => SCRIPT_GUJARATI,
        0x0B00..=0x0B7F => SCRIPT_ORIYA,
        0x0B80..=0x0BFF => SCRIPT_TAMIL,
        0x0C00..=0x0C7F => SCRIPT_TELUGU,
        0x0C80..=0x0CFF => SCRIPT_KANNADA,
        0x0D00..=0x0D7F => SCRIPT_MALAYALAM,
        0x0D80..=0x0DFF => SCRIPT_SINHALA,
        0x0E00..=0x0E7F => SCRIPT_THAI,
        0x0E80..=0x0EFF => SCRIPT_LAO,
        0x0F00..=0x0FFF => SCRIPT_TIBETAN,
        0x1000..=0x109F | 0xAA60..=0xAA7F => SCRIPT_MYANMAR,
        0x10A0..=0x10FF | 0x2D00..=0x2D2F => SCRIPT_GEORGIAN,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF
        | 0xFFA0..=0xFFDF => SCRIPT_HANGUL,
        0x1200..=0x139F | 0x2D80..=0x2DDF => SCRIPT_ETHIOPIC,
        0x13A0..=0x13FF => SCRIPT_CHEROKEE,
        0x1780..=0x17FF | 0x19E0..=0x19FF => SCRIPT_KHMER,
        0x1800..=0x18AF => SCRIPT_MONGOLIAN,
        0x2800..=0x28FF => SCRIPT_BRAILLE,
        0x2E80..=0x2FDF | 0x3400..=0x9FFF | 0xF900..=0xFAFF => SCRIPT_CJK_HAN,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF65..=0xFF9F => SCRIPT_KANA,
        0x3100..=0x312F | 0x31A0..=0x31BF => SCRIPT_BOPOMOFO,
        0x2FF0..=0x303F | 0x3190..=0x31EF | 0x3200..=0x33FF | 0xFE10..=0xFE6F
        | 0xFF00..=0xFF64 | 0xFFE0..=0xFFEF => SCRIPT_IDEOGRAPH,
        0xD800..=0xDFFF => SCRIPT_SURROGATES,
        0xE000..=0xF8FF => SCRIPT_PRIVATE,
        _ => SCRIPT_LATIN,
    }
}

fn mirror_char(ch: u16) -> u16 {
    match ch {
        0x0028 => 0x0029, // ( -> )
        0x0029 => 0x0028, // ) -> (
        0x003C => 0x003E, // < -> >
        0x003E => 0x003C, // > -> <
        0x005B => 0x005D, // [ -> ]
        0x005D => 0x005B, // ] -> [
        0x007B => 0x007D, // { -> }
        0x007D => 0x007B, // } -> {
        0x00AB => 0x00BB, // « -> »
        0x00BB => 0x00AB, // » -> «
        0x2039 => 0x203A,
        0x203A => 0x2039,
        _ => ch,
    }
}

/// Arabic contextual joining table: `(isolated, final, initial, medial)` Presentation Forms-B.
fn arabic_forms(ch: u16) -> Option<(u16, u16, Option<u16>, Option<u16>)> {
    Some(match ch {
        0x0621 => (0xFE80, 0xFE80, None, None),                         // HAMZA (non-joining)
        0x0622 => (0xFE81, 0xFE82, None, None),                         // ALEF MADDA
        0x0623 => (0xFE83, 0xFE84, None, None),                         // ALEF HAMZA ABOVE
        0x0624 => (0xFE85, 0xFE86, None, None),                         // WAW HAMZA
        0x0625 => (0xFE87, 0xFE88, None, None),                         // ALEF HAMZA BELOW
        0x0626 => (0xFE89, 0xFE8A, Some(0xFE8B), Some(0xFE8C)),         // YEH HAMZA
        0x0627 => (0xFE8D, 0xFE8E, None, None),                         // ALEF
        0x0628 => (0xFE8F, 0xFE90, Some(0xFE91), Some(0xFE92)),         // BEH
        0x0629 => (0xFE93, 0xFE94, None, None),                         // TEH MARBUTA
        0x062A => (0xFE95, 0xFE96, Some(0xFE97), Some(0xFE98)),         // TEH
        0x062B => (0xFE99, 0xFE9A, Some(0xFE9B), Some(0xFE9C)),         // THEH
        0x062C => (0xFE9D, 0xFE9E, Some(0xFE9F), Some(0xFEA0)),         // JEEM
        0x062D => (0xFEA1, 0xFEA2, Some(0xFEA3), Some(0xFEA4)),         // HAH
        0x062E => (0xFEA5, 0xFEA6, Some(0xFEA7), Some(0xFEA8)),         // KHAH
        0x062F => (0xFEA9, 0xFEAA, None, None),                         // DAL
        0x0630 => (0xFEAB, 0xFEAC, None, None),                         // THAL
        0x0631 => (0xFEAD, 0xFEAE, None, None),                         // REH
        0x0632 => (0xFEAF, 0xFEB0, None, None),                         // ZAIN
        0x0633 => (0xFEB1, 0xFEB2, Some(0xFEB3), Some(0xFEB4)),         // SEEN
        0x0634 => (0xFEB5, 0xFEB6, Some(0xFEB7), Some(0xFEB8)),         // SHEEN
        0x0635 => (0xFEB9, 0xFEBA, Some(0xFEBB), Some(0xFEBC)),         // SAD
        0x0636 => (0xFEBD, 0xFEBE, Some(0xFEBF), Some(0xFEC0)),         // DAD
        0x0637 => (0xFEC1, 0xFEC2, Some(0xFEC3), Some(0xFEC4)),         // TAH
        0x0638 => (0xFEC5, 0xFEC6, Some(0xFEC7), Some(0xFEC8)),         // ZAH
        0x0639 => (0xFEC9, 0xFECA, Some(0xFECB), Some(0xFECC)),         // AIN
        0x063A => (0xFECD, 0xFECE, Some(0xFECF), Some(0xFED0)),         // GHAIN
        0x0641 => (0xFED1, 0xFED2, Some(0xFED3), Some(0xFED4)),         // FEH
        0x0642 => (0xFED5, 0xFED6, Some(0xFED7), Some(0xFED8)),         // QAF
        0x0643 => (0xFED9, 0xFEDA, Some(0xFEDB), Some(0xFEDC)),         // KAF
        0x0644 => (0xFEDD, 0xFEDE, Some(0xFEDF), Some(0xFEE0)),         // LAM
        0x0645 => (0xFEE1, 0xFEE2, Some(0xFEE3), Some(0xFEE4)),         // MEEM
        0x0646 => (0xFEE5, 0xFEE6, Some(0xFEE7), Some(0xFEE8)),         // NOON
        0x0647 => (0xFEE9, 0xFEEA, Some(0xFEEB), Some(0xFEEC)),         // HEH
        0x0648 => (0xFEED, 0xFEEE, None, None),                         // WAW
        0x0649 => (0xFEEF, 0xFEF0, None, None),                         // ALEF MAKSURA
        0x064A => (0xFEF1, 0xFEF2, Some(0xFEF3), Some(0xFEF4)),         // YEH
        _ => return None,
    })
}

fn arabic_joins_left(ch: u16) -> bool {
    ch == 0x0640 || ch == 0x200D || arabic_forms(ch).is_some_and(|f| f.2.is_some())
}

fn arabic_joins_right(ch: u16) -> bool {
    ch == 0x0640 || ch == 0x200D || (ch != 0x0621 && arabic_forms(ch).is_some())
}

/// Resolve UAX #9 Bidi levels for UTF-16 `chars`.
fn resolve_bidi_levels(
    chars: &[u16],
    state: SCRIPT_STATE,
    control: SCRIPT_CONTROL,
) -> Vec<u8> {
    let n = chars.len();
    let base_level = state.bidi_level();
    if state.override_direction() {
        return vec![base_level; n];
    }

    let mut types: Vec<BidiClass> = chars.iter().map(|&c| bidi_class(c)).collect();
    let mut levels = vec![base_level; n];

    // Handle explicit directional overrides/embeddings (LRE/RLE/LRO/RLO/PDF).
    let mut stack: Vec<(u8, Option<BidiClass>)> = vec![(base_level, None)];
    for i in 0..n {
        let cur = *stack.last().unwrap();
        match chars[i] {
            0x202A => {
                let next = (cur.0 + 2) & !1;
                if next <= 61 { stack.push((next, None)); }
                types[i] = BidiClass::BN;
                levels[i] = cur.0;
            }
            0x202B => {
                let next = (cur.0 + 1) | 1;
                if next <= 61 { stack.push((next, None)); }
                types[i] = BidiClass::BN;
                levels[i] = cur.0;
            }
            0x202D => {
                let next = (cur.0 + 2) & !1;
                if next <= 61 { stack.push((next, Some(BidiClass::L))); }
                types[i] = BidiClass::BN;
                levels[i] = cur.0;
            }
            0x202E => {
                let next = (cur.0 + 1) | 1;
                if next <= 61 { stack.push((next, Some(BidiClass::R))); }
                types[i] = BidiClass::BN;
                levels[i] = cur.0;
            }
            0x202C => {
                if stack.len() > 1 { stack.pop(); }
                types[i] = BidiClass::BN;
                levels[i] = stack.last().unwrap().0;
            }
            _ => {
                levels[i] = cur.0;
                if let Some(ov) = cur.1 {
                    types[i] = ov;
                }
            }
        }
    }

    let sor = if (base_level & 1) != 0 { BidiClass::R } else { BidiClass::L };

    // W1-W2: NSM inherits previous; EN after AL becomes AN.
    let mut prev_strong = sor;
    for i in 0..n {
        if types[i] == BidiClass::NSM {
            types[i] = if i == 0 { sor } else { types[i - 1] };
        }
        match types[i] {
            BidiClass::L | BidiClass::R | BidiClass::AL => prev_strong = types[i],
            BidiClass::EN if prev_strong == BidiClass::AL && !control.numeric_override() => {
                types[i] = BidiClass::AN;
            }
            _ => {}
        }
    }
    // W3: AL -> R
    for t in &mut types {
        if *t == BidiClass::AL {
            *t = BidiClass::R;
        }
    }
    // W4-W6: separators/terminators adjacent to numbers.
    for i in 0..n {
        if types[i] == BidiClass::ES || types[i] == BidiClass::CS {
            let prev_is_en = i > 0 && types[i - 1] == BidiClass::EN;
            let next_is_en = i + 1 < n && types[i + 1] == BidiClass::EN;
            let prev_is_an = i > 0 && types[i - 1] == BidiClass::AN;
            let next_is_an = i + 1 < n && types[i + 1] == BidiClass::AN;
            if prev_is_en && next_is_en {
                types[i] = BidiClass::EN;
            } else if types[i] == BidiClass::CS && prev_is_an && next_is_an {
                types[i] = BidiClass::AN;
            } else {
                types[i] = BidiClass::ON;
            }
        } else if types[i] == BidiClass::ET {
            let adj_en = (i > 0 && types[i - 1] == BidiClass::EN)
                || (i + 1 < n && types[i + 1] == BidiClass::EN);
            types[i] = if adj_en { BidiClass::EN } else { BidiClass::ON };
        }
    }
    // W7: EN after L becomes L.
    let mut last_s = sor;
    for i in 0..n {
        match types[i] {
            BidiClass::L | BidiClass::R => last_s = types[i],
            BidiClass::EN if last_s == BidiClass::L => types[i] = BidiClass::L,
            _ => {}
        }
    }
    // N1-N2: Resolve neutrals.
    let is_neutral = |c: BidiClass| {
        matches!(c, BidiClass::WS | BidiClass::ON | BidiClass::B | BidiClass::BN)
    };
    let mut i = 0;
    while i < n {
        if is_neutral(types[i]) {
            let start = i;
            while i < n && is_neutral(types[i]) {
                i += 1;
            }
            let left = if start == 0 {
                sor
            } else {
                match types[start - 1] {
                    BidiClass::EN | BidiClass::AN => BidiClass::R,
                    x => x,
                }
            };
            let right = if i == n {
                sor
            } else {
                match types[i] {
                    BidiClass::EN | BidiClass::AN => BidiClass::R,
                    x => x,
                }
            };
            let resolved = if left == right && (left == BidiClass::L || left == BidiClass::R) {
                left
            } else {
                sor
            };
            for t in &mut types[start..i] {
                *t = resolved;
            }
        } else {
            i += 1;
        }
    }
    // I1-I2: Implicit levels.
    for i in 0..n {
        let lvl = levels[i];
        if (lvl & 1) == 0 {
            match types[i] {
                BidiClass::R => levels[i] = lvl + 1,
                BidiClass::AN | BidiClass::EN => levels[i] = lvl + 2,
                _ => {}
            }
        } else {
            match types[i] {
                BidiClass::L | BidiClass::EN | BidiClass::AN => levels[i] = lvl + 1,
                _ => {}
            }
        }
    }
    levels
}

// ---------------------------------------------------------------------------
// ScriptCache (font metrics & per-glyph width cache)
// ---------------------------------------------------------------------------

struct ScriptCacheData {
    height: i32,
    ave_char_width: i32,
    sfp: SCRIPT_FONTPROPERTIES,
    glyph_widths: HashMap<u16, i32>,
}

impl ScriptCacheData {
    unsafe fn from_hdc(hdc: usize) -> Self {
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        let ok = if hdc != 0 {
            gdi32::GetTextMetricsW(hdc, &mut tm) != FALSE
        } else {
            false
        };
        let (height, ave) = if ok && tm.tmHeight > 0 {
            (tm.tmHeight, tm.tmAveCharWidth.max(1))
        } else {
            (16, 8)
        };
        Self {
            height,
            ave_char_width: ave,
            sfp: SCRIPT_FONTPROPERTIES {
                c_bytes: std::mem::size_of::<SCRIPT_FONTPROPERTIES>() as i32,
                wg_blank: b' ' as u16,
                wg_default: 0,
                wg_invalid: 0,
                wg_kashida: 0x0640,
                i_kashida_width: ave.max(4),
            },
            glyph_widths: HashMap::new(),
        }
    }

    unsafe fn glyph_advance(&mut self, hdc: usize, glyph: u16) -> i32 {
        if let Some(&w) = self.glyph_widths.get(&glyph) {
            return w;
        }
        if is_zero_width_char(glyph) {
            self.glyph_widths.insert(glyph, 0);
            return 0;
        }
        let w = if hdc != 0 {
            let mut sz = SIZE { cx: 0, cy: 0 };
            let ch = [glyph];
            if gdi32::GetTextExtentPoint32W(hdc, ch.as_ptr(), 1, &mut sz) != FALSE && sz.cx > 0 {
                sz.cx
            } else {
                self.fallback_advance(glyph)
            }
        } else {
            self.fallback_advance(glyph)
        };
        self.glyph_widths.insert(glyph, w);
        w
    }

    fn fallback_advance(&self, ch: u16) -> i32 {
        let ave = self.ave_char_width.max(4);
        match ch {
            0x0020 => (ave * 2 / 3).max(3),
            0x0021 | 0x0027 | 0x002C | 0x002E | 0x003A | 0x003B | 0x0069 | 0x006C | 0x007C
            | 0x0049 => (ave * 2 / 3).max(3),
            0x004D | 0x0057 | 0x006D | 0x0077 => (ave * 4 / 3).max(ave + 1),
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF60 => ave * 2,
            _ => ave,
        }
    }
}

unsafe fn ensure_cache<'a>(hdc: usize, psc: *mut *mut c_void) -> Result<&'a mut ScriptCacheData, HRESULT> {
    if psc.is_null() {
        return Err(E_INVALIDARG);
    }
    let existing = psc.read_unaligned();
    if !existing.is_null() {
        return Ok(&mut *(existing as *mut ScriptCacheData));
    }
    if hdc == 0 {
        return Err(E_PENDING);
    }
    let cache = Box::into_raw(Box::new(ScriptCacheData::from_hdc(hdc)));
    psc.write_unaligned(cache as *mut c_void);
    Ok(&mut *cache)
}

// ---------------------------------------------------------------------------
// ScriptStringAnalysis State
// ---------------------------------------------------------------------------

struct AnalyzedRun {
    item: SCRIPT_ITEM,
    char_len: usize,
    glyphs: Vec<u16>,
    log_clust: Vec<u16>,
    visattr: Vec<SCRIPT_VISATTR>,
    advances: Vec<i32>,
    goffsets: Vec<GOFFSET>,
    abc: ABC,
}

struct ScriptStringAnalysisData {
    magic: u32,
    hdc: usize,
    flags: u32,
    chars: Vec<u16>,
    out_chars: i32,
    size: SIZE,
    log_attr: Vec<SCRIPT_LOGATTR>,
    runs: Vec<AnalyzedRun>,
    vis_to_log: Vec<i32>,
    cache: *mut c_void,
}

const SSA_MAGIC: u32 = 0x5553_5031; // 'USP1'

impl Drop for ScriptStringAnalysisData {
    fn drop(&mut self) {
        if !self.cache.is_null() {
            unsafe {
                let mut c = self.cache;
                let _ = ScriptFreeCache(&mut c);
            }
            self.cache = std::ptr::null_mut();
        }
    }
}

unsafe fn get_ssa<'a>(ssa: *mut c_void) -> Option<&'a ScriptStringAnalysisData> {
    if ssa.is_null() {
        return None;
    }
    let ptr = ssa as *const ScriptStringAnalysisData;
    if std::ptr::read_unaligned(&raw const (*ptr).magic) != SSA_MAGIC {
        return None;
    }
    Some(&*ptr)
}

// ---------------------------------------------------------------------------
// Core Algorithms (Itemize, Shape, Place, Break, Layout, CPtoX, XtoCP)
// ---------------------------------------------------------------------------

fn itemize_impl(
    chars: &[u16],
    control: SCRIPT_CONTROL,
    state: SCRIPT_STATE,
) -> Vec<(usize, SCRIPT_ANALYSIS)> {
    let n = chars.len();
    if n == 0 {
        return Vec::new();
    }
    let levels = resolve_bidi_levels(chars, state, control);
    let mut scripts: Vec<u16> = Vec::with_capacity(n);
    for (i, &c) in chars.iter().enumerate() {
        let mut sc = classify_script(c);
        // Attach combining diacritics and neutral punctuation to the surrounding script when appropriate.
        if sc == SCRIPT_DIACRITICAL && i > 0 {
            sc = scripts[i - 1];
        } else if sc == SCRIPT_PUNCTUATION && control.merge_neutral_items() && i > 0 {
            sc = scripts[i - 1];
        }
        scripts.push(sc);
    }

    let mut runs = Vec::new();
    let mut i = 0usize;
    while i < n {
        let start = i;
        let sc = scripts[i];
        let lvl = levels[i];
        i += 1;
        while i < n {
            // Never split a UTF-16 surrogate pair across items.
            let prev_hi = (0xD800..=0xDBFF).contains(&chars[i - 1]);
            let cur_lo = (0xDC00..=0xDFFF).contains(&chars[i]);
            if prev_hi && cur_lo {
                i += 1;
                continue;
            }
            // Don't split CR/LF except between them and non-CR.
            if scripts[i] == sc && levels[i] == lvl {
                i += 1;
            } else {
                break;
            }
        }
        let mut sa = SCRIPT_ANALYSIS::default();
        sa.set_script(sc);
        sa.set_f_rtl((lvl & 1) != 0);
        sa.set_f_layout_rtl((lvl & 1) != 0);
        let mut st = state;
        st.set_bidi_level(lvl);
        sa.s = st;
        runs.push((start, sa));
    }
    runs
}

/// Compute visual `[x_left, x_right]` spans for each logical cluster in a run.
struct ClusterSpan {
    char_start: usize,
    char_count: usize,
    x_left: i32,
    x_right: i32,
}

fn compute_cluster_spans(
    c_chars: usize,
    c_glyphs: usize,
    log_clust: &[u16],
    advances: &[i32],
    rtl: bool,
) -> (Vec<ClusterSpan>, i32) {
    let mut glyph_x = Vec::with_capacity(c_glyphs + 1);
    let mut acc = 0i32;
    for &adv in &advances[..c_glyphs] {
        glyph_x.push(acc);
        acc = acc.saturating_add(adv);
    }
    glyph_x.push(acc);
    let total_w = acc;

    // Group contiguous logical chars sharing the same log_clust[i].
    let mut groups: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < c_chars {
        let g = (log_clust[i] as usize).min(c_glyphs.saturating_sub(1));
        let start = i;
        while i < c_chars && (log_clust[i] as usize).min(c_glyphs.saturating_sub(1)) == g {
            i += 1;
        }
        groups.push((start, i - start, g));
    }

    let mut spans = Vec::with_capacity(groups.len());
    for (idx, &(c_start, c_cnt, g_start)) in groups.iter().enumerate() {
        let (g_lo, g_hi) = if !rtl {
            let next_g = groups
                .get(idx + 1)
                .map(|x| x.2)
                .unwrap_or(c_glyphs)
                .max(g_start + 1)
                .min(c_glyphs);
            (g_start, next_g)
        } else {
            // In RTL, logical index increases while visual glyph index decreases.
            let prev_g = if idx == 0 {
                c_glyphs
            } else {
                groups[idx - 1].2
            };
            let hi = prev_g.max(g_start + 1).min(c_glyphs);
            let lo = g_start.min(hi);
            (lo, hi)
        };
        let x_left = glyph_x.get(g_lo).copied().unwrap_or(0);
        let x_right = glyph_x.get(g_hi).copied().unwrap_or(total_w);
        spans.push(ClusterSpan {
            char_start: c_start,
            char_count: c_cnt,
            x_left,
            x_right,
        });
    }
    (spans, total_w)
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`usp10.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LpkPresent() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn UspAllocCache(size: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || size < 0 {
        return E_INVALIDARG;
    }
    let p = crate::kernel32::memory::HeapAlloc(
        crate::kernel32::memory::GetProcessHeap(),
        0x08,
        size as usize,
    );
    out.write_unaligned(p);
    if p.is_null() { E_OUTOFMEMORY } else { S_OK }
}

pub unsafe extern "win64" fn UspAllocTemp(size: i32, out: *mut *mut c_void) -> HRESULT {
    UspAllocCache(size, out)
}

pub unsafe extern "win64" fn UspFreeMem(mem: *mut c_void) -> HRESULT {
    if !mem.is_null() {
        crate::kernel32::memory::HeapFree(crate::kernel32::memory::GetProcessHeap(), 0, mem);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptFreeCache(psc: *mut *mut c_void) -> HRESULT {
    if psc.is_null() {
        return S_OK;
    }
    let p = psc.read_unaligned();
    if !p.is_null() {
        drop(Box::from_raw(p as *mut ScriptCacheData));
        psc.write_unaligned(std::ptr::null_mut());
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetProperties(
    pp_sp: *mut *const *const SCRIPT_PROPERTIES,
    pi_num_scripts: *mut i32,
) -> HRESULT {
    if pp_sp.is_null() && pi_num_scripts.is_null() {
        return E_INVALIDARG;
    }
    let table = script_prop_ptrs();
    if !pp_sp.is_null() {
        pp_sp.write_unaligned(table.as_ptr());
    }
    if !pi_num_scripts.is_null() {
        pi_num_scripts.write_unaligned(table.len() as i32);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetFontProperties(
    hdc: usize,
    psc: *mut *mut c_void,
    sfp: *mut SCRIPT_FONTPROPERTIES,
) -> HRESULT {
    if sfp.is_null() {
        return E_INVALIDARG;
    }
    let req = sfp.read_unaligned();
    if req.c_bytes != std::mem::size_of::<SCRIPT_FONTPROPERTIES>() as i32 {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    sfp.write_unaligned(cache.sfp);
    S_OK
}

pub unsafe extern "win64" fn ScriptCacheGetHeight(
    hdc: usize,
    psc: *mut *mut c_void,
    tm_height: *mut i32,
) -> HRESULT {
    if tm_height.is_null() {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    tm_height.write_unaligned(cache.height);
    S_OK
}

pub unsafe extern "win64" fn ScriptRecordDigitSubstitution(
    locale: u32,
    psds: *mut SCRIPT_DIGITSUBSTITUTE,
) -> HRESULT {
    if psds.is_null() {
        return E_INVALIDARG;
    }
    let lang = (locale & 0x03FF) as u16;
    let (nat_lang, sub_mode) = match lang {
        0x01 => (0x0001u16, SCRIPT_DIGITSUBSTITUTE_CONTEXT), // Arabic
        0x29 => (0x0029u16, SCRIPT_DIGITSUBSTITUTE_NATIONAL), // Persian
        0x1E => (0x001Eu16, SCRIPT_DIGITSUBSTITUTE_NONE), // Thai
        _ => (if lang == 0 { 0x0009 } else { lang }, SCRIPT_DIGITSUBSTITUTE_NONE),
    };
    psds.write_unaligned(SCRIPT_DIGITSUBSTITUTE {
        langs: (nat_lang as u32) | ((0x0009u32) << 16),
        substitute: sub_mode,
        dw_reserved: 0,
    });
    S_OK
}

pub unsafe extern "win64" fn ScriptApplyDigitSubstitution(
    psds: *const SCRIPT_DIGITSUBSTITUTE,
    psc: *mut SCRIPT_CONTROL,
    pss: *mut SCRIPT_STATE,
) -> HRESULT {
    if psc.is_null() || pss.is_null() {
        return E_INVALIDARG;
    }
    let sds = if psds.is_null() {
        let mut tmp = SCRIPT_DIGITSUBSTITUTE::default();
        let _ = ScriptRecordDigitSubstitution(0x0409, &mut tmp);
        tmp
    } else {
        psds.read_unaligned()
    };
    let mut sc = SCRIPT_CONTROL::default();
    let mut ss = SCRIPT_STATE::default();
    let mode = sds.substitute & 0xFF;
    let nat_lang = (sds.langs & 0xFFFF) as u16;
    match mode {
        SCRIPT_DIGITSUBSTITUTE_NONE => {
            sc.set_default_lang(0x0009);
        }
        SCRIPT_DIGITSUBSTITUTE_CONTEXT => {
            sc.set_default_lang(nat_lang);
            sc.set_context_digits(true);
            ss.set_digit_substitute(true);
            if (nat_lang & 0x03FF) == 0x01 {
                ss.set_arabic_num_context(true);
            }
        }
        SCRIPT_DIGITSUBSTITUTE_NATIONAL => {
            sc.set_default_lang(nat_lang);
            ss.set_digit_substitute(true);
        }
        SCRIPT_DIGITSUBSTITUTE_TRADITIONAL => {
            sc.set_default_lang(((sds.langs >> 16) & 0xFFFF) as u16);
        }
        _ => return E_INVALIDARG,
    }
    psc.write_unaligned(sc);
    pss.write_unaligned(ss);
    S_OK
}

pub unsafe extern "win64" fn ScriptIsComplex(
    chars: LPCWSTR,
    len: i32,
    flags: u32,
) -> HRESULT {
    if chars.is_null() || len < 0 {
        return E_INVALIDARG;
    }
    if len == 0 {
        return S_FALSE;
    }
    let slice = strings::read_wide_slice(chars, len as usize);
    for &c in &slice {
        if (flags & SIC_ASCIIDIGIT) != 0 && (0x0030..=0x0039).contains(&c) {
            return S_OK;
        }
        if (flags & SIC_NEUTRAL) != 0
            && matches!(bidi_class(c), BidiClass::WS | BidiClass::ON | BidiClass::CS | BidiClass::ES | BidiClass::ET)
        {
            return S_OK;
        }
        if (flags & SIC_COMPLEX) != 0 {
            let sc = classify_script(c);
            if script_props(sc).is_complex() || is_combining_mark(c as u32) {
                return S_OK;
            }
        }
    }
    S_FALSE
}

pub unsafe extern "win64" fn ScriptItemizeOpenType(
    chars: LPCWSTR,
    c_in_chars: i32,
    c_max_items: i32,
    ps_control: *const SCRIPT_CONTROL,
    ps_state: *const SCRIPT_STATE,
    p_items: *mut SCRIPT_ITEM,
    p_script_tags: *mut u32,
    pc_items: *mut i32,
) -> HRESULT {
    if chars.is_null() || p_items.is_null() || pc_items.is_null() || c_in_chars <= 0 || c_max_items < 2 {
        return E_INVALIDARG;
    }
    let slice = strings::read_wide_slice(chars, c_in_chars as usize);
    let control = if ps_control.is_null() {
        SCRIPT_CONTROL::default()
    } else {
        ps_control.read_unaligned()
    };
    let state = if ps_state.is_null() {
        SCRIPT_STATE::default()
    } else {
        ps_state.read_unaligned()
    };
    let runs = itemize_impl(&slice, control, state);
    if runs.len() + 1 > c_max_items as usize {
        return E_OUTOFMEMORY;
    }
    for (idx, &(pos, sa)) in runs.iter().enumerate() {
        p_items.add(idx).write_unaligned(SCRIPT_ITEM { i_char_pos: pos as i32, a: sa });
        if !p_script_tags.is_null() {
            p_script_tags.add(idx).write_unaligned(script_ot_tag(sa.script()));
        }
    }
    // Trailing sentinel item required by Uniscribe.
    p_items.add(runs.len()).write_unaligned(SCRIPT_ITEM {
        i_char_pos: c_in_chars,
        a: SCRIPT_ANALYSIS::default(),
    });
    pc_items.write_unaligned(runs.len() as i32);
    S_OK
}

pub unsafe extern "win64" fn ScriptItemize(
    chars: LPCWSTR,
    c_in_chars: i32,
    c_max_items: i32,
    ps_control: *const SCRIPT_CONTROL,
    ps_state: *const SCRIPT_STATE,
    p_items: *mut SCRIPT_ITEM,
    pc_items: *mut i32,
) -> HRESULT {
    ScriptItemizeOpenType(
        chars,
        c_in_chars,
        c_max_items,
        ps_control,
        ps_state,
        p_items,
        std::ptr::null_mut(),
        pc_items,
    )
}

pub unsafe extern "win64" fn ScriptLayout(
    c_runs: i32,
    pb_level: *const u8,
    pi_vis_to_log: *mut i32,
    pi_log_to_vis: *mut i32,
) -> HRESULT {
    if c_runs < 0 || pb_level.is_null() || (pi_vis_to_log.is_null() && pi_log_to_vis.is_null()) {
        return E_INVALIDARG;
    }
    let n = c_runs as usize;
    let mut levels = Vec::with_capacity(n);
    let mut max_lvl = 0u8;
    for i in 0..n {
        let l = pb_level.add(i).read_unaligned();
        if l > max_lvl {
            max_lvl = l;
        }
        levels.push(l);
    }
    // UAX #9 Rule L2: reverse contiguous sequences with level >= L from max_lvl down to 1.
    let mut vis_to_log: Vec<i32> = (0..n as i32).collect();
    let mut cur_lvl = max_lvl;
    while cur_lvl >= 1 {
        let mut i = 0;
        while i < n {
            if levels[vis_to_log[i] as usize] >= cur_lvl {
                let start = i;
                while i < n && levels[vis_to_log[i] as usize] >= cur_lvl {
                    i += 1;
                }
                vis_to_log[start..i].reverse();
            } else {
                i += 1;
            }
        }
        cur_lvl -= 1;
    }
    if !pi_vis_to_log.is_null() {
        for (vis, &log) in vis_to_log.iter().enumerate() {
            pi_vis_to_log.add(vis).write_unaligned(log);
        }
    }
    if !pi_log_to_vis.is_null() {
        for (vis, &log) in vis_to_log.iter().enumerate() {
            pi_log_to_vis.add(log as usize).write_unaligned(vis as i32);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptBreak(
    chars: LPCWSTR,
    c_chars: i32,
    psa: *const SCRIPT_ANALYSIS,
    psla: *mut SCRIPT_LOGATTR,
) -> HRESULT {
    if chars.is_null() || psla.is_null() || c_chars <= 0 {
        return E_INVALIDARG;
    }
    let _sa = if psa.is_null() {
        SCRIPT_ANALYSIS::default()
    } else {
        psa.read_unaligned()
    };
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let is_ws = |c: u16| matches!(c, 0x0009 | 0x0020 | 0x1680 | 0x2000..=0x200A | 0x3000);
    let is_cjk = |c: u16| matches!(c, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF);

    for i in 0..slice.len() {
        let ch = slice[i];
        let ws = is_ws(ch);
        let combining = is_combining_mark(ch as u32);
        let low_surr = (0xDC00..=0xDFFF).contains(&ch)
            && i > 0
            && (0xD800..=0xDBFF).contains(&slice[i - 1]);
        let char_stop = !combining && !low_surr;
        let prev_ws = i > 0 && is_ws(slice[i - 1]);
        let prev_hyphen = i > 0 && matches!(slice[i - 1], 0x002D | 0x2010 | 0x00AD);
        let soft_break = i > 0 && char_stop && !ws && (prev_ws || prev_hyphen || is_cjk(ch));
        let word_stop = i == 0 || (char_stop && !ws && prev_ws);
        psla.add(i)
            .write_unaligned(SCRIPT_LOGATTR::new(soft_break, ws, char_stop, word_stop, false));
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetCMap(
    hdc: usize,
    psc: *mut *mut c_void,
    chars: LPCWSTR,
    c_chars: i32,
    dw_flags: u32,
    out_glyphs: *mut u16,
) -> HRESULT {
    if chars.is_null() || out_glyphs.is_null() || c_chars < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let rtl = (dw_flags & SGCM_RTL) != 0;
    for (i, &c) in slice.iter().enumerate() {
        let g = if rtl { mirror_char(c) } else { c };
        out_glyphs.add(i).write_unaligned(g);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetGlyphABCWidth(
    hdc: usize,
    psc: *mut *mut c_void,
    w_glyph: u16,
    p_abc: *mut ABC,
) -> HRESULT {
    if p_abc.is_null() {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let adv = cache.glyph_advance(hdc, w_glyph).max(0) as u32;
    p_abc.write_unaligned(ABC { abc_a: 0, abc_b: adv, abc_c: 0 });
    S_OK
}

fn shape_chars_core(
    chars: &[u16],
    sa: &SCRIPT_ANALYSIS,
) -> (Vec<u16>, Vec<u16>, Vec<SCRIPT_VISATTR>) {
    let n = chars.len();
    let script = sa.script();
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    let inhibit_mirror = sa.s.inhibit_sym_swap();
    let sub_digits = sa.s.digit_substitute();

    // First build logical glyphs + visattrs.
    let mut logical_glyphs = Vec::with_capacity(n);
    let mut logical_vis = Vec::with_capacity(n);
    let mut log_clust = vec![0u16; n];

    for i in 0..n {
        let mut ch = chars[i];
        if sub_digits && (0x0030..=0x0039).contains(&ch) {
            if sa.s.arabic_num_context() || script == SCRIPT_ARABIC_NUMERIC {
                ch = 0x0660 + (ch - 0x0030);
            } else if script == SCRIPT_PERSIAN {
                ch = 0x06F0 + (ch - 0x0030);
            }
        }
        if rtl && !inhibit_mirror {
            ch = mirror_char(ch);
        }
        // Contextual Arabic shaping into Presentation Forms-B when in Arabic script.
        if script == SCRIPT_ARABIC && !sa.f_no_glyph_index() {
            if let Some((iso, fin, init, med)) = arabic_forms(ch) {
                let prev_joins = (0..i)
                    .rev()
                    .find(|&k| !is_combining_mark(chars[k] as u32))
                    .is_some_and(|k| arabic_joins_left(chars[k]));
                let next_joins = (i + 1..n)
                    .find(|&k| !is_combining_mark(chars[k] as u32))
                    .is_some_and(|k| arabic_joins_right(chars[k]));
                ch = match (prev_joins, next_joins) {
                    (true, true) => med.unwrap_or(fin),
                    (true, false) => fin,
                    (false, true) => init.unwrap_or(iso),
                    (false, false) => iso,
                };
            }
        }

        let comb = is_combining_mark(chars[i] as u32);
        let zw = is_zero_width_char(chars[i]);
        let just = if chars[i] == 0x0020 {
            if script == SCRIPT_ARABIC {
                SCRIPT_JUSTIFY_ARABIC_BLANK
            } else {
                SCRIPT_JUSTIFY_BLANK
            }
        } else if script_props(script).needs_char_justify() {
            SCRIPT_JUSTIFY_CHARACTER
        } else if script == SCRIPT_ARABIC && !comb {
            SCRIPT_JUSTIFY_ARABIC_NORMAL
        } else {
            SCRIPT_JUSTIFY_NONE
        };

        let glyph_idx = logical_glyphs.len() as u16;
        if comb && i > 0 {
            log_clust[i] = log_clust[i - 1];
        } else {
            log_clust[i] = glyph_idx;
        }
        logical_glyphs.push(ch);
        logical_vis.push(SCRIPT_VISATTR::new(just, !comb, comb, zw));
    }

    if rtl {
        let g_len = logical_glyphs.len();
        logical_glyphs.reverse();
        logical_vis.reverse();
        for c in &mut log_clust {
            *c = (g_len - 1) as u16 - *c;
        }
    }

    (logical_glyphs, log_clust, logical_vis)
}

pub unsafe extern "win64" fn ScriptShape(
    hdc: usize,
    psc: *mut *mut c_void,
    chars: LPCWSTR,
    c_chars: i32,
    c_max_glyphs: i32,
    psa: *mut SCRIPT_ANALYSIS,
    out_glyphs: *mut u16,
    log_clust: *mut u16,
    psva: *mut SCRIPT_VISATTR,
    pc_glyphs: *mut i32,
) -> HRESULT {
    if chars.is_null()
        || psa.is_null()
        || out_glyphs.is_null()
        || log_clust.is_null()
        || psva.is_null()
        || pc_glyphs.is_null()
        || c_chars < 0
        || c_max_glyphs < 0
    {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let sa = psa.read_unaligned();
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let (glyphs, clust, vis) = shape_chars_core(&slice, &sa);
    if glyphs.len() > c_max_glyphs as usize {
        return E_OUTOFMEMORY;
    }
    for (i, &g) in glyphs.iter().enumerate() {
        out_glyphs.add(i).write_unaligned(g);
    }
    for (i, &c) in clust.iter().enumerate() {
        log_clust.add(i).write_unaligned(c);
    }
    for (i, &v) in vis.iter().enumerate() {
        psva.add(i).write_unaligned(v);
    }
    pc_glyphs.write_unaligned(glyphs.len() as i32);
    S_OK
}

// Stack integer args from arg 9 onward are widened to 8-byte `isize` so Apple Darwin
// AAPCS64 stack argument layout matches Win64 8-byte qword slots (see `win32-rt/src/lib.rs`).
pub unsafe extern "win64" fn ScriptShapeOpenType(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *mut SCRIPT_ANALYSIS,
    _tag_script: u32,
    _tag_lang_sys: u32,
    _rc_range_chars: *const i32,
    _rp_range_props: *const *const c_void,
    _c_ranges: i32,
    chars: LPCWSTR,
    c_chars: isize,
    c_max_glyphs: isize,
    log_clust: *mut u16,
    p_char_props: *mut SCRIPT_CHARPROP,
    out_glyphs: *mut u16,
    out_glyph_props: *mut SCRIPT_GLYPHPROP,
    pc_glyphs: *mut i32,
) -> HRESULT {
    let c_chars = c_chars as i32;
    let c_max_glyphs = c_max_glyphs as i32;
    if chars.is_null()
        || psa.is_null()
        || log_clust.is_null()
        || out_glyphs.is_null()
        || out_glyph_props.is_null()
        || pc_glyphs.is_null()
        || c_chars < 0
        || c_max_glyphs < 0
    {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let sa = psa.read_unaligned();
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let (glyphs, clust, vis) = shape_chars_core(&slice, &sa);
    if glyphs.len() > c_max_glyphs as usize {
        return E_OUTOFMEMORY;
    }
    for (i, &g) in glyphs.iter().enumerate() {
        out_glyphs.add(i).write_unaligned(g);
        out_glyph_props
            .add(i)
            .write_unaligned(SCRIPT_GLYPHPROP { sva: vis[i], reserved: 0 });
    }
    for (i, &c) in clust.iter().enumerate() {
        log_clust.add(i).write_unaligned(c);
        if !p_char_props.is_null() {
            let alone = !is_combining_mark(slice[i] as u32);
            p_char_props
                .add(i)
                .write_unaligned(SCRIPT_CHARPROP { bits: u16::from(alone) });
        }
    }
    pc_glyphs.write_unaligned(glyphs.len() as i32);
    S_OK
}

pub unsafe extern "win64" fn ScriptPlace(
    hdc: usize,
    psc: *mut *mut c_void,
    glyphs: *const u16,
    c_glyphs: i32,
    psva: *const SCRIPT_VISATTR,
    _psa: *mut SCRIPT_ANALYSIS,
    pi_advance: *mut i32,
    p_goffset: *mut GOFFSET,
    p_abc: *mut ABC,
) -> HRESULT {
    if glyphs.is_null() || psva.is_null() || pi_advance.is_null() || c_glyphs < 0 {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let mut total_b: u32 = 0;
    for i in 0..c_glyphs as usize {
        let g = glyphs.add(i).read_unaligned();
        let va = psva.add(i).read_unaligned();
        let adv = if va.f_zero_width() {
            0
        } else {
            cache.glyph_advance(hdc, g).max(0)
        };
        pi_advance.add(i).write_unaligned(adv);
        if !p_goffset.is_null() {
            p_goffset.add(i).write_unaligned(GOFFSET { du: 0, dv: 0 });
        }
        total_b = total_b.saturating_add(adv as u32);
    }
    if !p_abc.is_null() {
        p_abc.write_unaligned(ABC { abc_a: 0, abc_b: total_b, abc_c: 0 });
    }
    S_OK
}

// `ScriptPlaceOpenType` takes 18 Win64 arguments, which exceeds `host_call_asm`'s
// 16-argument forwarding cap on ARM64 (where `[sp+0x40]/[sp+0x48]` hold saved `x19`/`x20`).
// Route through `win64_varargs_thunk!` so all 18 Win64 qword slots are read directly from
// the guest's contiguous Win64 argument area via `crate::incoming_rsp()`.
win64_varargs_thunk!(ScriptPlaceOpenType => script_place_open_type_impl);

unsafe extern "win64" fn script_place_open_type_impl(args: *const u64) -> HRESULT {
    #[cfg(not(target_arch = "x86_64"))]
    {
        let (rsp_lo, rsp_hi) = crate::incoming_rsp();
        if rsp_lo == 0 || args as u64 != rsp_lo || rsp_hi.saturating_sub(rsp_lo) < 18 * 8 {
            return E_INVALIDARG;
        }
    }
    let hdc = std::ptr::read_unaligned(args.add(0)) as usize;
    let psc = std::ptr::read_unaligned(args.add(1)) as usize as *mut *mut c_void;
    let psa = std::ptr::read_unaligned(args.add(2)) as usize as *mut SCRIPT_ANALYSIS;
    // args[3..=11]: tagScript, tagLangSys, rcRangeChars, rpRangeProperties, cRanges,
    //               pwcChars, pwLogClust, pCharProps, cChars
    let glyphs = std::ptr::read_unaligned(args.add(12)) as usize as *const u16;
    let p_glyph_props = std::ptr::read_unaligned(args.add(13)) as usize as *const SCRIPT_GLYPHPROP;
    let c_glyphs = std::ptr::read_unaligned(args.add(14)) as i32;
    let pi_advance = std::ptr::read_unaligned(args.add(15)) as usize as *mut i32;
    let p_goffset = std::ptr::read_unaligned(args.add(16)) as usize as *mut GOFFSET;
    let p_abc = std::ptr::read_unaligned(args.add(17)) as usize as *mut ABC;
    if glyphs.is_null() || p_glyph_props.is_null() || pi_advance.is_null() || c_glyphs < 0 {
        return E_INVALIDARG;
    }
    let mut vis = Vec::with_capacity(c_glyphs as usize);
    for i in 0..c_glyphs as usize {
        vis.push(p_glyph_props.add(i).read_unaligned().sva);
    }
    ScriptPlace(hdc, psc, glyphs, c_glyphs, vis.as_ptr(), psa, pi_advance, p_goffset, p_abc)
}

pub unsafe extern "win64" fn ScriptCPtoX(
    i_cp: i32,
    f_trailing: BOOL,
    c_chars: i32,
    c_glyphs: i32,
    pw_log_clust: *const u16,
    _psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    psa: *const SCRIPT_ANALYSIS,
    pi_x: *mut i32,
) -> HRESULT {
    if pw_log_clust.is_null() || pi_advance.is_null() || psa.is_null() || pi_x.is_null() || c_chars < 0 || c_glyphs < 0 {
        return E_INVALIDARG;
    }
    if c_chars == 0 || c_glyphs == 0 {
        pi_x.write_unaligned(0);
        return S_OK;
    }
    let sa = psa.read_unaligned();
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    let log_clust: Vec<u16> = (0..c_chars as usize).map(|i| pw_log_clust.add(i).read_unaligned()).collect();
    let advances: Vec<i32> = (0..c_glyphs as usize).map(|i| pi_advance.add(i).read_unaligned()).collect();
    let (spans, total_w) = compute_cluster_spans(c_chars as usize, c_glyphs as usize, &log_clust, &advances, rtl);

    let cp = if f_trailing != FALSE { i_cp.saturating_add(1) } else { i_cp };
    if cp <= 0 {
        pi_x.write_unaligned(if rtl { total_w } else { 0 });
        return S_OK;
    }
    if cp >= c_chars {
        pi_x.write_unaligned(if rtl { 0 } else { total_w });
        return S_OK;
    }

    let snap = script_props(sa.script()).needs_caret_info();
    let cp_u = cp as usize;
    for sp in &spans {
        if cp_u >= sp.char_start && cp_u < sp.char_start + sp.char_count {
            let offset_in_cluster = cp_u - sp.char_start;
            let width = sp.x_right - sp.x_left;
            let x = if !rtl {
                if snap || offset_in_cluster == 0 {
                    sp.x_left
                } else {
                    sp.x_left + (width * offset_in_cluster as i32) / sp.char_count as i32
                }
            } else if snap || offset_in_cluster == 0 {
                sp.x_right
            } else {
                sp.x_right - (width * offset_in_cluster as i32) / sp.char_count as i32
            };
            pi_x.write_unaligned(x);
            return S_OK;
        }
    }
    pi_x.write_unaligned(if rtl { 0 } else { total_w });
    S_OK
}

pub unsafe extern "win64" fn ScriptXtoCP(
    i_x: i32,
    c_chars: i32,
    c_glyphs: i32,
    pw_log_clust: *const u16,
    _psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    psa: *const SCRIPT_ANALYSIS,
    pi_cp: *mut i32,
    pi_trailing: *mut i32,
) -> HRESULT {
    if pw_log_clust.is_null()
        || pi_advance.is_null()
        || psa.is_null()
        || pi_cp.is_null()
        || pi_trailing.is_null()
        || c_chars < 0
        || c_glyphs < 0
    {
        return E_INVALIDARG;
    }
    let sa = psa.read_unaligned();
    let rtl = sa.f_rtl() && !sa.f_logical_order();

    if i_x < 0 {
        if rtl {
            pi_cp.write_unaligned(c_chars);
            pi_trailing.write_unaligned(0);
        } else {
            pi_cp.write_unaligned(-1);
            pi_trailing.write_unaligned(1);
        }
        return S_OK;
    }

    if c_chars == 0 || c_glyphs == 0 {
        pi_cp.write_unaligned(0);
        pi_trailing.write_unaligned(0);
        return S_OK;
    }

    let log_clust: Vec<u16> = (0..c_chars as usize).map(|i| pw_log_clust.add(i).read_unaligned()).collect();
    let advances: Vec<i32> = (0..c_glyphs as usize).map(|i| pi_advance.add(i).read_unaligned()).collect();
    let (spans, total_w) = compute_cluster_spans(c_chars as usize, c_glyphs as usize, &log_clust, &advances, rtl);

    if i_x >= total_w {
        if rtl {
            pi_cp.write_unaligned(-1);
            pi_trailing.write_unaligned(1);
        } else {
            pi_cp.write_unaligned(c_chars);
            pi_trailing.write_unaligned(0);
        }
        return S_OK;
    }

    let snap = script_props(sa.script()).needs_caret_info();
    for sp in &spans {
        if i_x >= sp.x_left && i_x < sp.x_right {
            let w = (sp.x_right - sp.x_left).max(1);
            let local_x = if rtl { sp.x_right - i_x } else { i_x - sp.x_left };
            if snap || sp.char_count == 1 {
                let trailing = if local_x * 2 >= w { sp.char_count as i32 } else { 0 };
                pi_cp.write_unaligned(sp.char_start as i32);
                pi_trailing.write_unaligned(trailing);
            } else {
                let sub = ((local_x as f64) * (sp.char_count as f64) / (w as f64)).clamp(0.0, sp.char_count as f64 - 1e-6);
                let idx = sub.floor() as usize;
                let frac = sub - idx as f64;
                pi_cp.write_unaligned((sp.char_start + idx) as i32);
                pi_trailing.write_unaligned(if frac >= 0.5 { 1 } else { 0 });
            }
            return S_OK;
        }
    }

    pi_cp.write_unaligned(if rtl { -1 } else { c_chars });
    pi_trailing.write_unaligned(if rtl { 1 } else { 0 });
    S_OK
}

pub unsafe extern "win64" fn ScriptGetLogicalWidths(
    psa: *const SCRIPT_ANALYSIS,
    c_chars: i32,
    c_glyphs: i32,
    pi_glyph_width: *const i32,
    pw_log_clust: *const u16,
    _psva: *const SCRIPT_VISATTR,
    pi_dx: *mut i32,
) -> HRESULT {
    if psa.is_null()
        || pi_glyph_width.is_null()
        || pw_log_clust.is_null()
        || pi_dx.is_null()
        || c_chars < 0
        || c_glyphs < 0
    {
        return E_INVALIDARG;
    }
    if c_chars == 0 {
        return S_OK;
    }
    let sa = psa.read_unaligned();
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    let log_clust: Vec<u16> = (0..c_chars as usize).map(|i| pw_log_clust.add(i).read_unaligned()).collect();
    let advances: Vec<i32> = (0..c_glyphs as usize).map(|i| pi_glyph_width.add(i).read_unaligned()).collect();
    let (spans, _) = compute_cluster_spans(c_chars as usize, c_glyphs as usize, &log_clust, &advances, rtl);

    for sp in &spans {
        let w = sp.x_right - sp.x_left;
        let base = w / sp.char_count as i32;
        let rem = w - base * sp.char_count as i32;
        for k in 0..sp.char_count {
            let dx = base + if (k as i32) < rem { 1 } else { 0 };
            pi_dx.add(sp.char_start + k).write_unaligned(dx);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptApplyLogicalWidth(
    pi_dx: *const i32,
    c_chars: i32,
    c_glyphs: i32,
    pw_log_clust: *const u16,
    _psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    psa: *const SCRIPT_ANALYSIS,
    p_abc: *mut ABC,
    pi_justify: *mut i32,
) -> HRESULT {
    if pi_dx.is_null()
        || pw_log_clust.is_null()
        || pi_advance.is_null()
        || psa.is_null()
        || pi_justify.is_null()
        || c_chars < 0
        || c_glyphs < 0
    {
        return E_INVALIDARG;
    }
    for g in 0..c_glyphs as usize {
        pi_justify.add(g).write_unaligned(pi_advance.add(g).read_unaligned());
    }
    if c_chars == 0 || c_glyphs == 0 {
        return S_OK;
    }
    let sa = psa.read_unaligned();
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    let log_clust: Vec<u16> = (0..c_chars as usize).map(|i| pw_log_clust.add(i).read_unaligned()).collect();
    let advances: Vec<i32> = (0..c_glyphs as usize).map(|i| pi_advance.add(i).read_unaligned()).collect();
    let (spans, _) = compute_cluster_spans(c_chars as usize, c_glyphs as usize, &log_clust, &advances, rtl);

    let mut total_b: u32 = 0;
    for sp in &spans {
        let mut target_w = 0i32;
        for k in 0..sp.char_count {
            target_w = target_w.saturating_add(pi_dx.add(sp.char_start + k).read_unaligned());
        }
        let orig_w = sp.x_right - sp.x_left;
        let diff = target_w - orig_w;
        let g_idx = (log_clust[sp.char_start] as usize).min(c_glyphs as usize - 1);
        let cur = pi_justify.add(g_idx).read_unaligned();
        pi_justify.add(g_idx).write_unaligned((cur + diff).max(0));
    }
    for g in 0..c_glyphs as usize {
        total_b = total_b.saturating_add(pi_justify.add(g).read_unaligned().max(0) as u32);
    }
    if !p_abc.is_null() {
        p_abc.write_unaligned(ABC { abc_a: 0, abc_b: total_b, abc_c: 0 });
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptJustify(
    psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    c_glyphs: i32,
    i_dx: i32,
    _i_min_kashida: i32,
    pi_justify: *mut i32,
) -> HRESULT {
    if psva.is_null() || pi_advance.is_null() || pi_justify.is_null() || c_glyphs < 0 {
        return E_INVALIDARG;
    }
    let n = c_glyphs as usize;
    let mut out = Vec::with_capacity(n);
    let mut blanks = Vec::new();
    let mut chars = Vec::new();
    for i in 0..n {
        let adv = pi_advance.add(i).read_unaligned();
        out.push(adv);
        let j = psva.add(i).read_unaligned().justification();
        if j == SCRIPT_JUSTIFY_BLANK || j == SCRIPT_JUSTIFY_ARABIC_BLANK {
            blanks.push(i);
        } else if j == SCRIPT_JUSTIFY_CHARACTER || j == SCRIPT_JUSTIFY_ARABIC_NORMAL {
            chars.push(i);
        }
    }
    let targets = if !blanks.is_empty() { &blanks } else { &chars };
    if i_dx != 0 && !targets.is_empty() {
        let count = targets.len() as i32;
        let per = i_dx / count;
        let mut rem = i_dx - per * count;
        let step = if rem > 0 { 1 } else { -1 };
        for &idx in targets {
            let extra = if rem != 0 {
                rem -= step;
                per + step
            } else {
                per
            };
            out[idx] = (out[idx] + extra).max(0);
        }
    }
    for (i, v) in out.into_iter().enumerate() {
        pi_justify.add(i).write_unaligned(v);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptTextOut(
    hdc: usize,
    psc: *mut *mut c_void,
    x: i32,
    y: i32,
    _fu_options: u32,
    _lprc: *const RECT,
    _psa: *const SCRIPT_ANALYSIS,
    _pwc_reserved: LPCWSTR,
    _i_reserved: isize,
    pw_glyphs: *const u16,
    c_glyphs: isize,
    _pi_advance: *const i32,
    _pi_justify: *const i32,
    _p_goffset: *const GOFFSET,
) -> HRESULT {
    let c_glyphs = c_glyphs as i32;
    if hdc == 0 || psc.is_null() || pw_glyphs.is_null() || c_glyphs < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    if c_glyphs == 0 {
        return S_OK;
    }
    let glyphs = strings::read_wide_slice(pw_glyphs, c_glyphs as usize);
    let ok = gdi32::TextOutW(hdc, x, y, glyphs.as_ptr(), glyphs.len() as i32);
    if ok != FALSE { S_OK } else { E_FAIL }
}

pub unsafe extern "win64" fn ScriptStringAnalyse(
    hdc: usize,
    p_string: *const c_void,
    c_string: i32,
    c_glyphs: i32,
    i_charset: i32,
    dw_flags: u32,
    i_req_width: i32,
    ps_control: *const SCRIPT_CONTROL,
    ps_state: *const SCRIPT_STATE,
    pi_dx: *const i32,
    _p_tabdef: *const SCRIPT_TABDEF,
    _pb_in_class: *const u8,
    pssa: *mut *mut c_void,
) -> HRESULT {
    if pssa.is_null() {
        return E_INVALIDARG;
    }
    pssa.write_unaligned(std::ptr::null_mut());
    if p_string.is_null() || c_string < 0 {
        return E_INVALIDARG;
    }
    if (dw_flags & SSA_GLYPHS) != 0 && hdc == 0 {
        return E_PENDING;
    }

    // Decode ANSI or UTF-16 input string.
    let mut chars: Vec<u16> = if i_charset == -1 {
        strings::read_wide_slice(p_string as *const u16, c_string as usize)
    } else {
        let bytes = std::slice::from_raw_parts(p_string as *const u8, c_string as usize);
        let decoded = strings::decode_cp(strings::ACP, bytes).unwrap_or_default();
        decoded.encode_utf16().collect()
    };

    if (dw_flags & SSA_PASSWORD) != 0 {
        let mask_ch = if !chars.is_empty() && c_string > 0 { 0x25CFu16 } else { b'*' as u16 };
        for c in &mut chars {
            *c = mask_ch;
        }
    }
    if (dw_flags & (SSA_HOTKEY | SSA_HIDEHOTKEY)) != 0 {
        // Strip single '&' accelerator prefix (preserving '&&' as '&').
        let mut stripped = Vec::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == b'&' as u16 {
                if i + 1 < chars.len() && chars[i + 1] == b'&' as u16 {
                    stripped.push(b'&' as u16);
                    i += 2;
                } else {
                    i += 1;
                }
            } else {
                stripped.push(chars[i]);
                i += 1;
            }
        }
        chars = stripped;
    }

    let mut state = if ps_state.is_null() {
        SCRIPT_STATE::default()
    } else {
        ps_state.read_unaligned()
    };
    if (dw_flags & SSA_RTL) != 0 {
        state.set_bidi_level(1);
    }
    let control = if ps_control.is_null() {
        SCRIPT_CONTROL::default()
    } else {
        ps_control.read_unaligned()
    };

    let mut cache_ptr: *mut c_void = if hdc != 0 {
        Box::into_raw(Box::new(ScriptCacheData::from_hdc(hdc))) as *mut c_void
    } else {
        Box::into_raw(Box::new(ScriptCacheData::from_hdc(0))) as *mut c_void
    };
    let line_height = (*(cache_ptr as *const ScriptCacheData)).height;

    let mut log_attr = vec![SCRIPT_LOGATTR::default(); chars.len()];
    if !chars.is_empty() {
        let _ = ScriptBreak(
            chars.as_ptr(),
            chars.len() as i32,
            std::ptr::null(),
            log_attr.as_mut_ptr(),
        );
    }

    let raw_items = itemize_impl(&chars, control, state);
    let mut runs = Vec::with_capacity(raw_items.len());
    let mut levels = Vec::with_capacity(raw_items.len());
    let mut total_w: i32 = 0;

    for (idx, &(start, sa)) in raw_items.iter().enumerate() {
        let end = raw_items.get(idx + 1).map(|x| x.0).unwrap_or(chars.len());
        let run_chars = &chars[start..end];
        let mut sa_mut = sa;
        let min_g = run_chars.len().saturating_mul(2).saturating_add(16);
        let hint_g = (c_glyphs.max(0) as usize).min(min_g.saturating_add(4096));
        let max_g = hint_g.max(min_g);
        let mut glyphs = vec![0u16; max_g];
        let mut log_clust = vec![0u16; run_chars.len()];
        let mut visattr = vec![SCRIPT_VISATTR::default(); max_g];
        let mut n_glyphs = 0i32;

        let hr = ScriptShape(
            hdc,
            &mut cache_ptr,
            run_chars.as_ptr(),
            run_chars.len() as i32,
            max_g as i32,
            &mut sa_mut,
            glyphs.as_mut_ptr(),
            log_clust.as_mut_ptr(),
            visattr.as_mut_ptr(),
            &mut n_glyphs,
        );
        if hr < 0 {
            let _ = ScriptFreeCache(&mut cache_ptr);
            return hr;
        }
        let ng = n_glyphs as usize;
        glyphs.truncate(ng);
        visattr.truncate(ng);

        let mut advances = vec![0i32; ng];
        let mut goffsets = vec![GOFFSET::default(); ng];
        let mut abc = ABC::default();
        let hr = ScriptPlace(
            hdc,
            &mut cache_ptr,
            glyphs.as_ptr(),
            n_glyphs,
            visattr.as_ptr(),
            &mut sa_mut,
            advances.as_mut_ptr(),
            goffsets.as_mut_ptr(),
            &mut abc,
        );
        if hr < 0 {
            let _ = ScriptFreeCache(&mut cache_ptr);
            return hr;
        }

        if !pi_dx.is_null() && !run_chars.is_empty() {
            let mut justified = vec![0i32; ng];
            let _ = ScriptApplyLogicalWidth(
                pi_dx.add(start),
                run_chars.len() as i32,
                n_glyphs,
                log_clust.as_ptr(),
                visattr.as_ptr(),
                advances.as_ptr(),
                &sa_mut,
                &mut abc,
                justified.as_mut_ptr(),
            );
            advances = justified;
        }

        total_w = total_w.saturating_add(abc.abc_b as i32);
        levels.push(sa_mut.s.bidi_level());
        runs.push(AnalyzedRun {
            item: SCRIPT_ITEM { i_char_pos: start as i32, a: sa_mut },
            char_len: run_chars.len(),
            glyphs,
            log_clust,
            visattr,
            advances,
            goffsets,
            abc,
        });
    }

    let mut vis_to_log = vec![0i32; runs.len()];
    if !runs.is_empty() {
        let _ = ScriptLayout(
            runs.len() as i32,
            levels.as_ptr(),
            vis_to_log.as_mut_ptr(),
            std::ptr::null_mut(),
        );
    }

    // Handle SSA_CLIP / SSA_FIT truncation when iReqWidth > 0.
    let mut out_chars = chars.len() as i32;
    if (dw_flags & (SSA_CLIP | SSA_FIT)) != 0 && i_req_width > 0 && total_w > i_req_width {
        let mut acc = 0i32;
        let mut fit = 0i32;
        'fit_loop: for run in &runs {
            let mut ldx = vec![0i32; run.char_len];
            let _ = ScriptGetLogicalWidths(
                &run.item.a,
                run.char_len as i32,
                run.glyphs.len() as i32,
                run.advances.as_ptr(),
                run.log_clust.as_ptr(),
                run.visattr.as_ptr(),
                ldx.as_mut_ptr(),
            );
            for w in ldx {
                if acc.saturating_add(w) > i_req_width {
                    break 'fit_loop;
                }
                acc = acc.saturating_add(w);
                fit += 1;
            }
        }
        out_chars = fit;
        total_w = acc;
    }

    let obj = Box::into_raw(Box::new(ScriptStringAnalysisData {
        magic: SSA_MAGIC,
        hdc,
        flags: dw_flags,
        chars,
        out_chars,
        size: SIZE { cx: total_w, cy: line_height },
        log_attr,
        runs,
        vis_to_log,
        cache: cache_ptr,
    }));
    pssa.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn ScriptStringFree(pssa: *mut *mut c_void) -> HRESULT {
    if pssa.is_null() {
        return E_INVALIDARG;
    }
    let p = pssa.read_unaligned();
    if p.is_null() {
        return E_INVALIDARG;
    }
    if get_ssa(p).is_none() {
        return E_INVALIDARG;
    }
    drop(Box::from_raw(p as *mut ScriptStringAnalysisData));
    pssa.write_unaligned(std::ptr::null_mut());
    S_OK
}

pub unsafe extern "win64" fn ScriptStringValidate(ssa: *mut c_void) -> HRESULT {
    if get_ssa(ssa).is_some() { S_OK } else { E_INVALIDARG }
}

pub unsafe extern "win64" fn ScriptString_pSize(ssa: *mut c_void) -> *const SIZE {
    match get_ssa(ssa) {
        Some(a) => &a.size as *const SIZE,
        None => std::ptr::null(),
    }
}

pub unsafe extern "win64" fn ScriptString_pcOutChars(ssa: *mut c_void) -> *const i32 {
    match get_ssa(ssa) {
        Some(a) => &a.out_chars as *const i32,
        None => std::ptr::null(),
    }
}

pub unsafe extern "win64" fn ScriptString_pLogAttr(ssa: *mut c_void) -> *const SCRIPT_LOGATTR {
    match get_ssa(ssa) {
        Some(a) => a.log_attr.as_ptr(),
        None => std::ptr::null(),
    }
}

pub unsafe extern "win64" fn ScriptStringCPtoX(
    ssa: *mut c_void,
    icp: i32,
    f_trailing: BOOL,
    p_x: *mut i32,
) -> HRESULT {
    if p_x.is_null() {
        return E_INVALIDARG;
    }
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    if a.runs.is_empty() {
        p_x.write_unaligned(0);
        return S_OK;
    }
    let mut x_acc = 0i32;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        let start = run.item.i_char_pos;
        let end = start + run.char_len as i32;
        if icp >= start && icp < end {
            let mut local_x = 0i32;
            let hr = ScriptCPtoX(
                icp - start,
                f_trailing,
                run.char_len as i32,
                run.glyphs.len() as i32,
                run.log_clust.as_ptr(),
                run.visattr.as_ptr(),
                run.advances.as_ptr(),
                &run.item.a,
                &mut local_x,
            );
            if hr < 0 {
                return hr;
            }
            p_x.write_unaligned(x_acc + local_x);
            return S_OK;
        }
        x_acc = x_acc.saturating_add(run.abc.abc_b as i32);
    }
    if icp < 0 {
        p_x.write_unaligned(0);
    } else {
        p_x.write_unaligned(a.size.cx);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptStringXtoCP(
    ssa: *mut c_void,
    i_x: i32,
    pi_ch: *mut i32,
    pi_trailing: *mut i32,
) -> HRESULT {
    if pi_ch.is_null() || pi_trailing.is_null() {
        return E_INVALIDARG;
    }
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    let rtl_base = (a.flags & SSA_RTL) != 0;
    if i_x < 0 {
        if rtl_base {
            pi_ch.write_unaligned(a.chars.len() as i32);
            pi_trailing.write_unaligned(0);
        } else {
            pi_ch.write_unaligned(-1);
            pi_trailing.write_unaligned(1);
        }
        return S_OK;
    }
    let mut x_acc = 0i32;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        let run_w = run.abc.abc_b as i32;
        if i_x < x_acc + run_w {
            let mut local_cp = 0i32;
            let mut local_tr = 0i32;
            let hr = ScriptXtoCP(
                i_x - x_acc,
                run.char_len as i32,
                run.glyphs.len() as i32,
                run.log_clust.as_ptr(),
                run.visattr.as_ptr(),
                run.advances.as_ptr(),
                &run.item.a,
                &mut local_cp,
                &mut local_tr,
            );
            if hr < 0 {
                return hr;
            }
            pi_ch.write_unaligned(run.item.i_char_pos + local_cp);
            pi_trailing.write_unaligned(local_tr);
            return S_OK;
        }
        x_acc = x_acc.saturating_add(run_w);
    }
    if rtl_base {
        pi_ch.write_unaligned(-1);
        pi_trailing.write_unaligned(1);
    } else {
        pi_ch.write_unaligned(a.chars.len() as i32);
        pi_trailing.write_unaligned(0);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptStringGetLogicalWidths(
    ssa: *mut c_void,
    pi_dx: *mut i32,
) -> HRESULT {
    if pi_dx.is_null() {
        return E_INVALIDARG;
    }
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    for run in &a.runs {
        let hr = ScriptGetLogicalWidths(
            &run.item.a,
            run.char_len as i32,
            run.glyphs.len() as i32,
            run.advances.as_ptr(),
            run.log_clust.as_ptr(),
            run.visattr.as_ptr(),
            pi_dx.add(run.item.i_char_pos as usize),
        );
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptStringGetOrder(ssa: *mut c_void, pu_order: *mut u32) -> HRESULT {
    if pu_order.is_null() {
        return E_INVALIDARG;
    }
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    let mut vis_pos = 0u32;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        let rtl = run.item.a.f_rtl();
        for k in 0..run.char_len {
            let log_ch = run.item.i_char_pos as usize + if rtl { run.char_len - 1 - k } else { k };
            pu_order.add(log_ch).write_unaligned(vis_pos);
            vis_pos += 1;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptStringOut(
    ssa: *mut c_void,
    i_x: i32,
    i_y: i32,
    u_options: u32,
    prc: *const RECT,
    _i_min_sel: i32,
    _i_max_sel: i32,
    _f_disabled: BOOL,
) -> HRESULT {
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    if a.hdc == 0 {
        return S_OK;
    }
    let mut cur_x = i_x;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        let mut c_ptr = a.cache;
        let hr = ScriptTextOut(
            a.hdc,
            &mut c_ptr,
            cur_x,
            i_y,
            u_options,
            prc,
            &run.item.a,
            std::ptr::null(),
            0,
            run.glyphs.as_ptr(),
            run.glyphs.len() as isize,
            run.advances.as_ptr(),
            std::ptr::null(),
            run.goffsets.as_ptr(),
        );
        if hr < 0 {
            return hr;
        }
        cur_x = cur_x.saturating_add(run.abc.abc_b as i32);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetFontScriptTags(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    c_max_tags: i32,
    p_script_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    if pc_tags.is_null() || c_max_tags < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let tags: &[u32] = if !psa.is_null() {
        let sc = psa.read_unaligned().script();
        &[script_ot_tag(sc)]
    } else {
        &[ot_tag(b"DFLT"), ot_tag(b"latn"), ot_tag(b"grek"), ot_tag(b"cyrl"), ot_tag(b"arab"), ot_tag(b"hebr")]
    };
    pc_tags.write_unaligned(tags.len() as i32);
    if c_max_tags < tags.len() as i32 {
        return E_OUTOFMEMORY;
    }
    if !p_script_tags.is_null() {
        for (i, &t) in tags.iter().enumerate() {
            p_script_tags.add(i).write_unaligned(t);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetFontLanguageTags(
    hdc: usize,
    psc: *mut *mut c_void,
    _psa: *const SCRIPT_ANALYSIS,
    _tag_script: u32,
    c_max_tags: i32,
    p_lang_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    if pc_tags.is_null() || c_max_tags < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let tags = [ot_tag(b"dflt")];
    pc_tags.write_unaligned(tags.len() as i32);
    if c_max_tags < tags.len() as i32 {
        return E_OUTOFMEMORY;
    }
    if !p_lang_tags.is_null() {
        p_lang_tags.write_unaligned(tags[0]);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetFontFeatureTags(
    hdc: usize,
    psc: *mut *mut c_void,
    _psa: *const SCRIPT_ANALYSIS,
    _tag_script: u32,
    _tag_lang_sys: u32,
    c_max_tags: i32,
    p_feature_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    if pc_tags.is_null() || c_max_tags < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let tags = [ot_tag(b"liga"), ot_tag(b"kern"), ot_tag(b"ccmp"), ot_tag(b"locl")];
    pc_tags.write_unaligned(tags.len() as i32);
    if c_max_tags < tags.len() as i32 {
        return E_OUTOFMEMORY;
    }
    if !p_feature_tags.is_null() {
        for (i, &t) in tags.iter().enumerate() {
            p_feature_tags.add(i).write_unaligned(t);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptGetFontAlternateGlyphs(
    hdc: usize,
    psc: *mut *mut c_void,
    _psa: *const SCRIPT_ANALYSIS,
    _tag_script: u32,
    _tag_lang_sys: u32,
    _tag_feature: u32,
    w_glyph_id: u16,
    c_max_alternates: i32,
    p_alternates: *mut u16,
    pc_alternates: *mut i32,
) -> HRESULT {
    if pc_alternates.is_null() || c_max_alternates < 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    pc_alternates.write_unaligned(1);
    if c_max_alternates < 1 {
        return E_OUTOFMEMORY;
    }
    if !p_alternates.is_null() {
        p_alternates.write_unaligned(w_glyph_id);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptSubstituteSingleGlyph(
    hdc: usize,
    psc: *mut *mut c_void,
    _psa: *const SCRIPT_ANALYSIS,
    _tag_script: u32,
    _tag_lang_sys: u32,
    _tag_feature: u32,
    _l_parameter: i32,
    w_glyph_id: u16,
    pw_out_glyph_id: *mut u16,
) -> HRESULT {
    if pw_out_glyph_id.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    pw_out_glyph_id.write_unaligned(w_glyph_id);
    S_OK
}

pub unsafe extern "win64" fn ScriptPositionSingleGlyph(
    hdc: usize,
    psc: *mut *mut c_void,
    _psa: *const SCRIPT_ANALYSIS,
    _tag_script: u32,
    _tag_lang_sys: u32,
    _tag_feature: u32,
    _l_parameter: i32,
    w_glyph_id: u16,
    i_advance: isize,
    g_offset_packed: u64,
    pi_out_advance: *mut i32,
    p_out_goffset: *mut GOFFSET,
) -> HRESULT {
    let i_advance = i_advance as i32;
    if pi_out_advance.is_null() || p_out_goffset.is_null() {
        return E_INVALIDARG;
    }
    let _ = w_glyph_id;
    if let Err(hr) = ensure_cache(hdc, psc) {
        return hr;
    }
    let g_offset = GOFFSET {
        du: g_offset_packed as i32,
        dv: (g_offset_packed >> 32) as i32,
    };
    pi_out_advance.write_unaligned(i_advance);
    p_out_goffset.write_unaligned(g_offset);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usp10_itemize_bidi_and_layout() {
        unsafe {
            // Mixed Latin + Hebrew + Latin string.
            let text: Vec<u16> = "Hi שלום ok".encode_utf16().collect();
            let mut items = vec![SCRIPT_ITEM::default(); 16];
            let mut tags = vec![0u32; 16];
            let mut count = 0i32;

            assert_eq!(
                ScriptItemizeOpenType(
                    text.as_ptr(),
                    text.len() as i32,
                    items.len() as i32,
                    std::ptr::null(),
                    std::ptr::null(),
                    items.as_mut_ptr(),
                    tags.as_mut_ptr(),
                    &mut count,
                ),
                S_OK
            );
            assert!(count >= 3, "expected at least 3 runs, got {count}");
            // Sentinel item must equal cInChars.
            assert_eq!(items[count as usize].i_char_pos, text.len() as i32);

            // Verify Hebrew run is RTL with bidi level 1 and 'hebr' OpenType tag.
            let hebrew_idx = (0..count as usize)
                .find(|&i| items[i].a.script() == SCRIPT_HEBREW)
                .expect("Hebrew run missing");
            assert!(items[hebrew_idx].a.f_rtl());
            assert_eq!(items[hebrew_idx].a.s.bidi_level(), 1);
            assert_eq!(tags[hebrew_idx], ot_tag(b"hebr"));

            // ScriptLayout UAX #9 L2 test: levels [0, 1, 2, 1, 0] -> visual order [0, 3, 2, 1, 4].
            let lvls = [0u8, 1, 2, 1, 0];
            let mut v2l = [0i32; 5];
            let mut l2v = [0i32; 5];
            assert_eq!(ScriptLayout(5, lvls.as_ptr(), v2l.as_mut_ptr(), l2v.as_mut_ptr()), S_OK);
            assert_eq!(v2l, [0, 3, 2, 1, 4]);
            assert_eq!(l2v, [0, 3, 2, 1, 4]);
        }
    }

    #[test]
    fn usp10_shape_place_cptox_xtocp_and_arabic_joining() {
        unsafe {
            let hdc = gdi32::CreateCompatibleDC(0);
            assert_ne!(hdc, 0);
            let mut sc: *mut c_void = std::ptr::null_mut();

            // 1. E_PENDING when cache is null and hdc is 0.
            let hello: Vec<u16> = "Hello".encode_utf16().collect();
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_LATIN);
            let mut glyphs = [0u16; 16];
            let mut log_clust = [0u16; 16];
            let mut vis = [SCRIPT_VISATTR::default(); 16];
            let mut n_glyphs = 0i32;
            assert_eq!(
                ScriptShape(0, &mut sc, hello.as_ptr(), 5, 16, &mut sa, glyphs.as_mut_ptr(), log_clust.as_mut_ptr(), vis.as_mut_ptr(), &mut n_glyphs),
                E_PENDING
            );

            // 2. Shape + Place with valid HDC populates cache.
            assert_eq!(
                ScriptShape(hdc, &mut sc, hello.as_ptr(), 5, 16, &mut sa, glyphs.as_mut_ptr(), log_clust.as_mut_ptr(), vis.as_mut_ptr(), &mut n_glyphs),
                S_OK
            );
            assert!(!sc.is_null());
            assert_eq!(n_glyphs, 5);

            let mut adv = [0i32; 16];
            let mut goff = [GOFFSET::default(); 16];
            let mut abc = ABC::default();
            assert_eq!(
                ScriptPlace(hdc, &mut sc, glyphs.as_ptr(), n_glyphs, vis.as_ptr(), &mut sa, adv.as_mut_ptr(), goff.as_mut_ptr(), &mut abc),
                S_OK
            );
            assert!(abc.abc_b > 0);
            let sum_adv: i32 = adv[..5].iter().sum();
            assert_eq!(abc.abc_b as i32, sum_adv);

            // 3. ScriptCPtoX & ScriptXtoCP round-trip on LTR run.
            let mut x2 = 0i32;
            assert_eq!(ScriptCPtoX(2, FALSE, 5, 5, log_clust.as_ptr(), vis.as_ptr(), adv.as_ptr(), &sa, &mut x2), S_OK);
            assert_eq!(x2, adv[0] + adv[1]);

            let mut cp = 0i32;
            let mut tr = 0i32;
            assert_eq!(ScriptXtoCP(x2 + 1, 5, 5, log_clust.as_ptr(), vis.as_ptr(), adv.as_ptr(), &sa, &mut cp, &mut tr), S_OK);
            assert_eq!(cp, 2);
            assert_eq!(tr, 0);

            // Negative X -> cp = -1, trailing = 1.
            assert_eq!(ScriptXtoCP(-5, 5, 5, log_clust.as_ptr(), vis.as_ptr(), adv.as_ptr(), &sa, &mut cp, &mut tr), S_OK);
            assert_eq!((cp, tr), (-1, 1));

            // 4. Arabic contextual shaping ("سلم" -> Seen initial, Lam medial, Meem final, reversed visually).
            let arabic: Vec<u16> = "\u{0633}\u{0644}\u{0645}".encode_utf16().collect();
            let mut sa_ar = SCRIPT_ANALYSIS::default();
            sa_ar.set_script(SCRIPT_ARABIC);
            sa_ar.set_f_rtl(true);
            let mut ar_g = [0u16; 8];
            let mut ar_lc = [0u16; 8];
            let mut ar_vis = [SCRIPT_VISATTR::default(); 8];
            let mut ar_ng = 0i32;
            assert_eq!(
                ScriptShape(hdc, &mut sc, arabic.as_ptr(), 3, 8, &mut sa_ar, ar_g.as_mut_ptr(), ar_lc.as_mut_ptr(), ar_vis.as_mut_ptr(), &mut ar_ng),
                S_OK
            );
            assert_eq!(ar_ng, 3);
            // Visual order (left-to-right): [Meem final (FEE2), Lam medial (FEE0), Seen initial (FEB3)].
            assert_eq!(&ar_g[..3], &[0xFEE2, 0xFEE0, 0xFEB3]);
            assert_eq!(&ar_lc[..3], &[2, 1, 0]);

            // Font properties, height, and logical widths.
            let mut sfp = SCRIPT_FONTPROPERTIES {
                c_bytes: std::mem::size_of::<SCRIPT_FONTPROPERTIES>() as i32,
                ..Default::default()
            };
            assert_eq!(ScriptGetFontProperties(0, &mut sc, &mut sfp), S_OK);
            assert_eq!(sfp.wg_blank, b' ' as u16);

            let mut ldx = [0i32; 5];
            assert_eq!(ScriptGetLogicalWidths(&sa, 5, 5, adv.as_ptr(), log_clust.as_ptr(), vis.as_ptr(), ldx.as_mut_ptr()), S_OK);
            assert_eq!(&ldx[..5], &adv[..5]);

            // Apply custom logical widths.
            let custom_dx = [10, 12, 14, 16, 18];
            let mut just = [0i32; 5];
            let mut new_abc = ABC::default();
            assert_eq!(
                ScriptApplyLogicalWidth(custom_dx.as_ptr(), 5, 5, log_clust.as_ptr(), vis.as_ptr(), adv.as_ptr(), &sa, &mut new_abc, just.as_mut_ptr()),
                S_OK
            );
            assert_eq!(new_abc.abc_b, 70);

            assert_eq!(ScriptFreeCache(&mut sc), S_OK);
            assert!(sc.is_null());
            gdi32::DeleteDC(hdc);
        }
    }

    #[test]
    fn usp10_script_string_analyse_properties_break_and_digits() {
        unsafe {
            // ScriptGetProperties.
            let mut pp_sp: *const *const SCRIPT_PROPERTIES = std::ptr::null();
            let mut n_scripts = 0i32;
            assert_eq!(ScriptGetProperties(&mut pp_sp, &mut n_scripts), S_OK);
            assert!(n_scripts as usize == SCRIPT_TABLE.len());
            assert!(!pp_sp.is_null());
            assert!((**pp_sp.add(SCRIPT_ARABIC as usize)).is_complex());
            assert!(!(**pp_sp.add(SCRIPT_LATIN as usize)).is_complex());

            // ScriptIsComplex.
            let ascii: Vec<u16> = "Hello world".encode_utf16().collect();
            let arab: Vec<u16> = "مرحبا".encode_utf16().collect();
            assert_eq!(ScriptIsComplex(ascii.as_ptr(), ascii.len() as i32, SIC_COMPLEX), S_FALSE);
            assert_eq!(ScriptIsComplex(arab.as_ptr(), arab.len() as i32, SIC_COMPLEX), S_OK);

            // ScriptRecordDigitSubstitution & ScriptApplyDigitSubstitution.
            let mut sds = SCRIPT_DIGITSUBSTITUTE::default();
            assert_eq!(ScriptRecordDigitSubstitution(0x0401, &mut sds), S_OK); // ar-SA
            let mut sc = SCRIPT_CONTROL::default();
            let mut ss = SCRIPT_STATE::default();
            assert_eq!(ScriptApplyDigitSubstitution(&sds, &mut sc, &mut ss), S_OK);
            assert!(ss.digit_substitute());
            assert!(ss.arabic_num_context());

            // ScriptStringAnalyse + accessors + CPtoX + XtoCP + ScriptStringOut + Free.
            let hdc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(hdc, 200, 40);
            gdi32::SelectObject(hdc, bmp);

            let text: Vec<u16> = "Hello World".encode_utf16().collect();
            let mut ssa: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ScriptStringAnalyse(
                    hdc,
                    text.as_ptr() as *const c_void,
                    text.len() as i32,
                    text.len() as i32 * 2,
                    -1,
                    SSA_GLYPHS | SSA_BREAK,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut ssa,
                ),
                S_OK
            );
            assert_eq!(ScriptStringValidate(ssa), S_OK);
            let sz = &*ScriptString_pSize(ssa);
            assert!(sz.cx > 0 && sz.cy > 0);
            assert_eq!(*ScriptString_pcOutChars(ssa), text.len() as i32);

            let log_attr = ScriptString_pLogAttr(ssa);
            assert!(!log_attr.is_null());
            assert!((*log_attr.add(5)).f_white_space());
            assert!((*log_attr.add(6)).f_soft_break());
            assert!((*log_attr.add(6)).f_word_stop());

            let mut x = 0i32;
            assert_eq!(ScriptStringCPtoX(ssa, 6, FALSE, &mut x), S_OK);
            assert!(x > 0 && x < sz.cx);

            let mut ch = 0i32;
            let mut tr = 0i32;
            assert_eq!(ScriptStringXtoCP(ssa, x + 1, &mut ch, &mut tr), S_OK);
            assert_eq!(ch, 6);

            assert_eq!(ScriptStringOut(ssa, 4, 4, 0, std::ptr::null(), 0, 0, FALSE), S_OK);
            assert_eq!(ScriptStringFree(&mut ssa), S_OK);
            assert!(ssa.is_null());

            gdi32::DeleteObject(bmp);
            gdi32::DeleteDC(hdc);
        }
    }

    #[test]
    fn usp10_opentype_justify_cmap_and_rtl_caret() {
        unsafe {
            let hdc = gdi32::CreateCompatibleDC(0);
            let mut sc: *mut c_void = std::ptr::null_mut();

            // ScriptGetCMap with SGCM_RTL mirrors parentheses/brackets.
            let parens: Vec<u16> = "(a)[b]".encode_utf16().collect();
            let mut mapped = [0u16; 6];
            assert_eq!(ScriptGetCMap(hdc, &mut sc, parens.as_ptr(), 6, SGCM_RTL, mapped.as_mut_ptr()), S_OK);
            assert_eq!(mapped[0], b')' as u16);
            assert_eq!(mapped[2], b'(' as u16);
            assert_eq!(mapped[3], b']' as u16);
            assert_eq!(mapped[5], b'[' as u16);

            // ScriptShapeOpenType (including widened 8-byte stack args with dirty upper 32 bits)
            // + ScriptPlaceOpenType (18-arg Win64 varargs thunk) + ScriptJustify.
            let text: Vec<u16> = "a b c".encode_utf16().collect();
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_LATIN);
            let mut lc = [0u16; 5];
            let mut cprops = [SCRIPT_CHARPROP::default(); 5];
            let mut g = [0u16; 8];
            let mut gprops = [SCRIPT_GLYPHPROP::default(); 8];
            let mut ng = 0i32;
            let dirty_5 = ((0xDEAD_BEEFu64 << 32) | 5u64) as isize;
            let dirty_8 = ((0xCAFE_BABEu64 << 32) | 8u64) as isize;
            assert_eq!(
                ScriptShapeOpenType(
                    hdc, &mut sc, &mut sa, ot_tag(b"latn"), ot_tag(b"dflt"),
                    std::ptr::null(), std::ptr::null(), 0,
                    text.as_ptr(), dirty_5, dirty_8, lc.as_mut_ptr(), cprops.as_mut_ptr(),
                    g.as_mut_ptr(), gprops.as_mut_ptr(), &mut ng,
                ),
                S_OK
            );
            assert_eq!(ng, 5);
            let mut adv = [0i32; 5];
            let mut goff = [GOFFSET { du: 99, dv: 99 }; 5];
            let mut abc = ABC::default();
            #[cfg(not(target_arch = "x86_64"))]
            {
                use std::sync::atomic::{AtomicU64, Ordering};
                static TEST_USP_RSP_LO: AtomicU64 = AtomicU64::new(0);
                static TEST_USP_RSP_HI: AtomicU64 = AtomicU64::new(0);
                fn test_usp_rsp() -> (u64, u64) {
                    (TEST_USP_RSP_LO.load(Ordering::Acquire), TEST_USP_RSP_HI.load(Ordering::Acquire))
                }
                // Without incoming_rsp, calling the 18-arg thunk safely returns E_INVALIDARG.
                TEST_USP_RSP_LO.store(0, Ordering::Release);
                TEST_USP_RSP_HI.store(0, Ordering::Release);
                crate::set_incoming_rsp_reader(test_usp_rsp);
                assert_eq!(
                    ScriptPlaceOpenType(
                        hdc as u64, &mut sc as *mut _ as u64, &mut sa as *mut _ as u64,
                        ot_tag(b"latn") as u64, 0, 0, 0, 0, 0, 0, 0, 0,
                    ),
                    E_INVALIDARG
                );
                // Full 18-slot Win64 guest stack frame (args 0..3 homed into [0..4], args 4..17 in [4..18]).
                let mut stack = [0u64; 24];
                stack[4] = ot_tag(b"dflt") as u64;
                stack[8] = text.as_ptr() as u64;
                stack[9] = lc.as_ptr() as u64;
                stack[10] = cprops.as_ptr() as u64;
                stack[11] = 5;
                stack[12] = g.as_ptr() as u64;
                stack[13] = gprops.as_ptr() as u64;
                stack[14] = ng as u64;
                stack[15] = adv.as_mut_ptr() as u64;
                stack[16] = goff.as_mut_ptr() as u64;
                stack[17] = &mut abc as *mut _ as u64;
                let lo = stack.as_ptr() as u64;
                TEST_USP_RSP_LO.store(lo, Ordering::Release);
                TEST_USP_RSP_HI.store(lo + (stack.len() * 8) as u64, Ordering::Release);
                let hr = ScriptPlaceOpenType(
                    hdc as u64, &mut sc as *mut _ as u64, &mut sa as *mut _ as u64,
                    ot_tag(b"latn") as u64, stack[4], 0, 0, 0,
                    stack[8], stack[9], stack[10], stack[11],
                );
                TEST_USP_RSP_LO.store(0, Ordering::Release);
                TEST_USP_RSP_HI.store(0, Ordering::Release);
                assert_eq!(hr, S_OK);
                assert_eq!(goff[0], GOFFSET { du: 0, dv: 0 });
                assert_eq!(abc.abc_b as i32, adv.iter().sum::<i32>());
            }
            #[cfg(target_arch = "x86_64")]
            {
                let args: [u64; 18] = [
                    hdc as u64,
                    &mut sc as *mut _ as u64,
                    &mut sa as *mut _ as u64,
                    ot_tag(b"latn") as u64,
                    ot_tag(b"dflt") as u64,
                    0,
                    0,
                    0,
                    text.as_ptr() as u64,
                    lc.as_ptr() as u64,
                    cprops.as_ptr() as u64,
                    5,
                    g.as_ptr() as u64,
                    gprops.as_ptr() as u64,
                    ng as u64,
                    adv.as_mut_ptr() as u64,
                    goff.as_mut_ptr() as u64,
                    &mut abc as *mut _ as u64,
                ];
                assert_eq!(script_place_open_type_impl(args.as_ptr()), S_OK);
                assert_eq!(goff[0], GOFFSET { du: 0, dv: 0 });
                assert_eq!(abc.abc_b as i32, adv.iter().sum::<i32>());
            }
            let vis: Vec<SCRIPT_VISATTR> = gprops[..5].iter().map(|p| p.sva).collect();
            let mut just = [0i32; 5];
            assert_eq!(ScriptJustify(vis.as_ptr(), adv.as_ptr(), 5, 20, 0, just.as_mut_ptr()), S_OK);
            let orig_sum: i32 = adv.iter().sum();
            let just_sum: i32 = just.iter().sum();
            assert_eq!(just_sum, orig_sum + 20);
            // Extra 20 px distributed across the 2 spaces (indices 1 and 3).
            assert_eq!(just[1] - adv[1], 10);
            assert_eq!(just[3] - adv[3], 10);

            // RTL ScriptCPtoX & ScriptXtoCP: logical char 0 sits at the RIGHT edge (total width).
            let mut sa_rtl = SCRIPT_ANALYSIS::default();
            sa_rtl.set_script(SCRIPT_HEBREW);
            sa_rtl.set_f_rtl(true);
            let rtl_lc = [2u16, 1, 0];
            let rtl_adv = [10i32, 10, 10];
            let rtl_vis = [SCRIPT_VISATTR::new(0, true, false, false); 3];
            let mut x_lead0 = 0i32;
            let mut x_trail0 = 0i32;
            assert_eq!(ScriptCPtoX(0, FALSE, 3, 3, rtl_lc.as_ptr(), rtl_vis.as_ptr(), rtl_adv.as_ptr(), &sa_rtl, &mut x_lead0), S_OK);
            assert_eq!(ScriptCPtoX(0, TRUE, 3, 3, rtl_lc.as_ptr(), rtl_vis.as_ptr(), rtl_adv.as_ptr(), &sa_rtl, &mut x_trail0), S_OK);
            assert_eq!((x_lead0, x_trail0), (30, 20));
            // i_cp == i32::MAX with f_trailing = TRUE must saturate without overflowing.
            let mut x_max = -1i32;
            assert_eq!(ScriptCPtoX(i32::MAX, TRUE, 3, 3, rtl_lc.as_ptr(), rtl_vis.as_ptr(), rtl_adv.as_ptr(), &sa_rtl, &mut x_max), S_OK);
            assert_eq!(x_max, 0);

            // ScriptStringAnalyse: negative c_glyphs must clamp safely, and multi-run SSA_CLIP
            // must break out of the outer run loop once width is exceeded.
            let multi: Vec<u16> = "AB\u{05D0}i".encode_utf16().collect();
            let custom_dx = [20i32, 20, 5, 5];
            let mut ssa_clip: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ScriptStringAnalyse(
                    hdc,
                    multi.as_ptr() as *const c_void,
                    multi.len() as i32,
                    -7,
                    -1,
                    SSA_GLYPHS | SSA_CLIP,
                    30,
                    std::ptr::null(),
                    std::ptr::null(),
                    custom_dx.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut ssa_clip,
                ),
                S_OK
            );
            // First char width=20 fits; second char width=20 exceeds 30 -> clip must stop at 1,
            // NOT pick up narrow width=5 chars from the subsequent Hebrew/Latin runs.
            assert_eq!(*ScriptString_pcOutChars(ssa_clip), 1);
            assert_eq!((*ScriptString_pSize(ssa_clip)).cx, 20);
            assert_eq!(ScriptStringFree(&mut ssa_clip), S_OK);

            let (mut cp, mut tr) = (0i32, 0i32);
            assert_eq!(ScriptXtoCP(28, 3, 3, rtl_lc.as_ptr(), rtl_vis.as_ptr(), rtl_adv.as_ptr(), &sa_rtl, &mut cp, &mut tr), S_OK);
            assert_eq!((cp, tr), (0, 0)); // near right edge = leading half of logical char 0

            assert_eq!(ScriptFreeCache(&mut sc), S_OK);
            gdi32::DeleteDC(hdc);
        }
    }
}
