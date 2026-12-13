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
use std::sync::{Arc, Mutex, OnceLock};

mod opentype;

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
pub const SCRIPT_JUSTIFY_ARABIC_KASHIDA: u16 = 8;
pub const SCRIPT_JUSTIFY_ARABIC_ALEF: u16 = 9;
pub const SCRIPT_JUSTIFY_ARABIC_HA: u16 = 10;
pub const SCRIPT_JUSTIFY_ARABIC_RA: u16 = 11;
pub const SCRIPT_JUSTIFY_ARABIC_BA: u16 = 12;
pub const SCRIPT_JUSTIFY_ARABIC_BARA: u16 = 13;
pub const SCRIPT_JUSTIFY_ARABIC_SEEN: u16 = 14;
pub const SCRIPT_JUSTIFY_ARABIC_SEEN_M: u16 = 15;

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

impl ABC {
    fn advance(self) -> i32 {
        (self.abc_a as i64 + self.abc_b as i64 + self.abc_c as i64)
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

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

pub(in crate::misc) fn is_combining_mark(ch: u32) -> bool {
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

pub(in crate::misc) fn is_zero_width_char(ch: u16) -> bool {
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
    glyph_widths: Mutex<HashMap<u16, i32>>,
    cmap: Mutex<HashMap<u32, u16>>,
    abc_widths: Mutex<HashMap<u16, ABC>>,
    indexed: bool,
    layout: OnceLock<opentype::Layout>,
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
        let mut cache = Self {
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
            glyph_widths: Mutex::new(HashMap::new()),
            cmap: Mutex::new(HashMap::new()),
            abc_widths: Mutex::new(HashMap::new()),
            indexed: ok && tm.tmPitchAndFamily & (2 | 4 | 8) != 0,
            layout: OnceLock::new(),
        };
        if cache.indexed {
            if let Ok((glyphs, _)) = cache.map_chars(hdc, &[0x20, 0xfffd, 0x0640]) {
                cache.sfp.wg_blank = glyphs[0];
                cache.sfp.wg_invalid = glyphs[1];
                cache.sfp.wg_kashida = glyphs[2];
                cache.sfp.i_kashida_width = if glyphs[2] != 0 {
                    cache
                        .glyph_abc(hdc, &glyphs[2..])
                        .map_or(0, |w| w[0].advance())
                } else {
                    0
                };
            } else {
                cache.indexed = false;
            }
        }
        cache
    }

    // Keep UTF-16 character codes, face-specific glyph indices, and ABC
    // widths in separate caches. The same integer has a different meaning
    // in each domain. A cache-only lookup cannot manufacture a mapping.
    unsafe fn map_chars(&self, hdc: usize, chars: &[u16]) -> Result<(Vec<u16>, bool), HRESULT> {
        let key = |i: usize| {
            let first = chars[i];
            if (0xd800..=0xdbff).contains(&first)
                && chars
                    .get(i + 1)
                    .is_some_and(|u| (0xdc00..=0xdfff).contains(u))
            {
                ((first as u32) << 16 | chars[i + 1] as u32, 2)
            } else {
                (first as u32, 1)
            }
        };
        let mut out = vec![0u16; chars.len()];
        let mut i = 0;
        let mut missing = false;
        {
            let cmap = self.cmap.lock().unwrap();
            while i < chars.len() {
                let (code, len) = key(i);
                let Some(&glyph) = cmap.get(&code) else { break };
                out[i] = glyph;
                missing |= glyph == 0;
                i += len;
            }
        }
        if i != chars.len() {
            if hdc == 0 {
                return Err(E_PENDING);
            }
            let count = (chars.len() - i) as i32;
            if gdi32::GetGlyphIndicesW(hdc, chars[i..].as_ptr(), count, out[i..].as_mut_ptr(), 1)
                != count as u32
            {
                return Err(E_FAIL);
            }
            let mut cmap = self.cmap.lock().unwrap();
            while i < chars.len() {
                let (code, len) = key(i);
                if out[i] == u16::MAX {
                    out[i] = 0;
                    missing = true;
                }
                if len == 2 {
                    out[i + 1] = 0;
                }
                cmap.insert(code, out[i]);
                i += len;
            }
        }
        Ok((out, missing))
    }

    unsafe fn glyph_abc(&self, hdc: usize, glyphs: &[u16]) -> Result<Vec<ABC>, HRESULT> {
        let mut widths = Vec::with_capacity(glyphs.len());
        {
            let known = self.abc_widths.lock().unwrap();
            for glyph in glyphs {
                let Some(&width) = known.get(glyph) else {
                    break;
                };
                widths.push(width);
            }
        }
        let first = widths.len();
        if first != glyphs.len() {
            if hdc == 0 {
                return Err(E_PENDING);
            }
            widths.resize(glyphs.len(), ABC::default());
            if gdi32::GetCharABCWidthsI(
                hdc,
                0,
                (glyphs.len() - first) as u32,
                glyphs[first..].as_ptr(),
                widths[first..].as_mut_ptr().cast(),
            ) == FALSE
            {
                return Err(E_FAIL);
            }
            let mut known = self.abc_widths.lock().unwrap();
            for i in first..glyphs.len() {
                known.insert(glyphs[i], widths[i]);
            }
        }
        Ok(widths)
    }

    unsafe fn layout(&self, hdc: usize) -> Result<&opentype::Layout, HRESULT> {
        if let Some(layout) = self.layout.get() {
            return Ok(layout);
        }
        if hdc == 0 {
            return Err(E_PENDING);
        }
        let layout = opentype::Layout::load(hdc)?;
        Ok(self.layout.get_or_init(|| layout))
    }

    unsafe fn glyph_advance(&self, hdc: usize, glyph: u16) -> i32 {
        if let Some(&w) = self.glyph_widths.lock().unwrap().get(&glyph) {
            return w;
        }
        if is_zero_width_char(glyph) {
            self.glyph_widths.lock().unwrap().insert(glyph, 0);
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
        self.glyph_widths.lock().unwrap().insert(glyph, w);
        w
    }

    fn fallback_advance(&self, ch: u16) -> i32 {
        let ave = self.ave_char_width.max(4);
        match ch {
            0x0020 => (ave.saturating_mul(2) / 3).max(3),
            0x0021 | 0x0027 | 0x002C | 0x002E | 0x003A | 0x003B | 0x0069 | 0x006C | 0x007C
            | 0x0049 => (ave.saturating_mul(2) / 3).max(3),
            0x004D | 0x0057 | 0x006D | 0x0077 => {
                (ave.saturating_mul(4) / 3).max(ave.saturating_add(1))
            }
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF60 => {
                ave.saturating_mul(2)
            }
            _ => ave,
        }
    }
}

// SCRIPT_CACHE is an opaque handle. Look it up instead of dereferencing
// a guest-supplied address. Taking an Arc also keeps the layout tables
// alive if a concurrent ScriptFreeCache removes the registration.
fn script_caches() -> &'static Mutex<HashMap<usize, Arc<ScriptCacheData>>> {
    static CACHES: OnceLock<Mutex<HashMap<usize, Arc<ScriptCacheData>>>> = OnceLock::new();
    CACHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_cache<T>(registry: &mut HashMap<usize, Arc<T>>, cache: &Arc<T>) -> *mut c_void {
    // Do not reuse a recently freed Arc address as an opaque handle.
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    loop {
        let handle = NEXT.fetch_add(1, Ordering::Relaxed);
        if handle != 0 && !registry.contains_key(&handle) {
            registry.insert(handle, cache.clone());
            return handle as *mut c_void;
        }
    }
}

unsafe fn ensure_cache(hdc: usize, psc: *mut *mut c_void) -> Result<Arc<ScriptCacheData>, HRESULT> {
    if !gdi32::guest_buffer(psc, 1, false) {
        return Err(E_INVALIDARG);
    }
    let registry = script_caches().lock().unwrap();
    let existing = psc.read_unaligned();
    if !existing.is_null() {
        return registry
            .get(&(existing as usize))
            .cloned()
            .ok_or(E_INVALIDARG);
    }
    drop(registry);
    if hdc == 0 {
        return Err(E_PENDING);
    }
    if !gdi32::guest_buffer(psc, 1, true) || gdi32::GetCurrentObject(hdc, 6 /* OBJ_FONT */) == 0 {
        return Err(E_INVALIDARG);
    }
    let cache = Arc::new(ScriptCacheData::from_hdc(hdc));
    // Font lookup touches the DC and font resource registries. Hold no
    // script handle lock across it. A concurrent initializer can win.
    let mut registry = script_caches().lock().unwrap();
    let existing = psc.read_unaligned();
    if !existing.is_null() {
        return registry
            .get(&(existing as usize))
            .cloned()
            .ok_or(E_INVALIDARG);
    }
    psc.write_unaligned(register_cache(&mut registry, &cache));
    Ok(cache)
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
    width: i32,
}

struct ScriptStringAnalysisData {
    hdc: usize,
    flags: u32,
    chars: Vec<u16>,
    out_chars: i32,
    size: SIZE,
    log_attr: Vec<SCRIPT_LOGATTR>,
    runs: Vec<AnalyzedRun>,
    vis_to_log: Vec<i32>,
    cache: usize,
}

fn analyses() -> &'static Mutex<HashMap<usize, Arc<ScriptStringAnalysisData>>> {
    static ANALYSES: OnceLock<Mutex<HashMap<usize, Arc<ScriptStringAnalysisData>>>> =
        OnceLock::new();
    ANALYSES.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Drop for ScriptStringAnalysisData {
    fn drop(&mut self) {
        script_caches().lock().unwrap().remove(&self.cache);
    }
}

fn get_ssa(ssa: *mut c_void) -> Option<Arc<ScriptStringAnalysisData>> {
    analyses().lock().unwrap().get(&(ssa as usize)).cloned()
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
    glyphs: std::ops::Range<usize>,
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
            glyphs: g_lo..g_hi,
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
    if !gdi32::guest_buffer(psc, 1, true) {
        return E_INVALIDARG;
    }
    let mut registry = script_caches().lock().unwrap();
    let p = psc.read_unaligned();
    if !p.is_null() {
        if registry.remove(&(p as usize)).is_none() {
            return E_INVALIDARG;
        }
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
    if !gdi32::guest_buffer(sfp, 1, true) {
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
    if chars.is_null()
        || out_glyphs.is_null()
        || c_chars < 0
        || !gdi32::guest_buffer(chars, c_chars as usize, false)
        || !gdi32::guest_buffer(out_glyphs, c_chars as usize, true)
    {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let mut result = S_OK;
    let mut at = 0;
    let mut block = [0u16; 1024];
    while at < c_chars as usize {
        let mut n = block.len().min(c_chars as usize - at);
        for (i, ch) in block[..n].iter_mut().enumerate() {
            let u = chars.add(at + i).read_unaligned();
            *ch = if dw_flags & SGCM_RTL != 0 {
                mirror_char(u)
            } else {
                u
            };
        }
        if at + n < c_chars as usize && (0xd800..=0xdbff).contains(&block[n - 1]) {
            n -= 1;
        }
        let (glyphs, missing) = match cache.map_chars(hdc, &block[..n]) {
            Ok(mapped) => mapped,
            Err(hr) => return hr,
        };
        if missing {
            result = S_FALSE;
        }
        for (i, &glyph) in glyphs.iter().enumerate() {
            out_glyphs.add(at + i).write_unaligned(glyph);
        }
        at += n;
    }
    result
}

pub unsafe extern "win64" fn ScriptGetGlyphABCWidth(
    hdc: usize,
    psc: *mut *mut c_void,
    w_glyph: u16,
    p_abc: *mut ABC,
) -> HRESULT {
    if !gdi32::guest_buffer(p_abc, 1, true) {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    match cache.glyph_abc(hdc, &[w_glyph]) {
        Ok(widths) => {
            p_abc.write_unaligned(widths[0]);
            S_OK
        }
        Err(E_FAIL) => S_FALSE,
        Err(hr) => hr,
    }
}

pub(in crate::misc) fn arabic_shape_code(
    chars: &[u16],
    i: usize,
    ch: u16,
    before: bool,
    after: bool,
) -> u16 {
    let Some((iso, fin, init, med)) = arabic_forms(ch) else {
        return ch;
    };
    let previous = chars[..i]
        .iter()
        .rev()
        .find(|&&u| !is_combining_mark(u as u32))
        .map_or(before, |&u| arabic_joins_left(u));
    let next = chars[i + 1..]
        .iter()
        .find(|&&u| !is_combining_mark(u as u32))
        .map_or(after, |&u| arabic_joins_right(u));
    match (previous, next) {
        (true, true) => med.unwrap_or(fin),
        (true, false) => fin,
        (false, true) => init.unwrap_or(iso),
        (false, false) => iso,
    }
}

// GetCharacterPlacement can request explicit ligation and/or kerning.
// Reuse the checked OpenType parser and keep a logical character map
// separate from the visual order applied by GDI.
pub(in crate::misc) unsafe fn placement_layout(
    hdc: usize,
    height: i32,
    chars: &[u16],
    glyphs: &mut Vec<u16>,
    ligate: Option<u16>,
    kerning: bool,
) -> Result<(Vec<usize>, Vec<i32>, Vec<bool>), HRESULT> {
    if chars.len() != glyphs.len() {
        return Err(E_INVALIDARG);
    }
    if ligate.is_none() && !kerning && !chars.iter().any(|c| (0xd800..=0xdbff).contains(c)) {
        return Ok((
            (0..chars.len()).collect(),
            vec![0; chars.len()],
            chars.iter().map(|&c| is_combining_mark(c as u32)).collect(),
        ));
    }
    let layout = if ligate.is_some() || kerning {
        Some(opentype::Layout::load(hdc)?)
    } else {
        None
    };
    let mut index = Vec::with_capacity(chars.len());
    let mut kern = Vec::new();
    let mut marks = Vec::with_capacity(chars.len());
    let mut output = Vec::with_capacity(chars.len());
    let mut start = 0;
    while start < chars.len() {
        let script = script_ot_tag(classify_script(chars[start]));
        let mut end = start;
        let mut ids = Vec::new();
        let mut clusters = Vec::new();
        let mut vis = Vec::new();
        while end < chars.len() {
            let ch = chars[end];
            let mark = is_combining_mark(ch as u32);
            if !mark && script_ot_tag(classify_script(ch)) != script {
                break;
            }
            let pair = (0xd800..=0xdbff).contains(&ch)
                && chars
                    .get(end + 1)
                    .is_some_and(|c| (0xdc00..=0xdfff).contains(c));
            let width = if pair { 2 } else { 1 };
            if end - start + width > u16::MAX as usize {
                break;
            }
            clusters.resize(clusters.len() + width, ids.len() as u16);
            ids.push(glyphs[end]);
            vis.push(SCRIPT_VISATTR::new(SCRIPT_JUSTIFY_NONE, true, mark, false));
            end += width;
        }
        if let Some(layout) = &layout {
            if let Some(limit) = ligate {
                let features =
                    opentype::Features::for_gdi(script, ot_tag(b"liga"), end - start, limit);
                layout.substitute_ranges(&features, &mut ids, &mut clusters, &mut vis, false)?;
            }
            if kerning {
                let features = opentype::Features::for_gdi(script, ot_tag(b"kern"), end - start, 0);
                let values =
                    layout.position_ranges(&features, &ids, &clusters, &vis, false, height)?;
                kern.extend(values.iter().map(|v| v[2]));
            }
        }
        index.extend(clusters.iter().map(|&c| output.len() + c as usize));
        marks.extend(vis.iter().map(|a| a.f_diacritic()));
        output.extend(ids);
        start = end;
    }
    if !kerning {
        kern.resize(output.len(), 0);
    }
    *glyphs = output;
    Ok((index, kern, marks))
}

// Arabic justification classes follow Wine 12.0-rc2
// dlls/gdi32/uniscribe/shape.c (Copyright 2010 CodeWeavers, Aric Stewart,
// LGPL-2.1-or-later) and the SCRIPT_JUSTIFY enum. Determine the connecting
// form while the logical character order is still available.
fn arabic_justification(ch: u16, shaped: u16) -> u16 {
    if ch == 0x0640 {
        return SCRIPT_JUSTIFY_ARABIC_KASHIDA;
    }
    let Some((iso, final_form, initial, medial)) = arabic_forms(ch) else {
        return SCRIPT_JUSTIFY_NONE;
    };
    if shaped == iso {
        return SCRIPT_JUSTIFY_NONE;
    }
    if ch == 0x0633 {
        if Some(shaped) == initial {
            return SCRIPT_JUSTIFY_ARABIC_SEEN;
        }
        if Some(shaped) == medial {
            return SCRIPT_JUSTIFY_ARABIC_SEEN_M;
        }
    }
    if shaped == final_form {
        return match ch {
            0x0622 | 0x0623 | 0x0625 | 0x0627 => SCRIPT_JUSTIFY_ARABIC_ALEF,
            0x0647 => SCRIPT_JUSTIFY_ARABIC_HA,
            0x0631 => SCRIPT_JUSTIFY_ARABIC_RA,
            0x0628 => SCRIPT_JUSTIFY_ARABIC_BA,
            _ => SCRIPT_JUSTIFY_NONE,
        };
    }
    if Some(shaped) == medial {
        SCRIPT_JUSTIFY_ARABIC_NORMAL
    } else {
        SCRIPT_JUSTIFY_NONE
    }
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
            ch = arabic_shape_code(chars, i, ch, sa.word0 & 0x1000 != 0, sa.word0 & 0x2000 != 0);
        }

        let comb = is_combining_mark(chars[i] as u32);
        let zw = is_zero_width_char(chars[i]);
        let just = if chars[i] == 0x0020 {
            if script == SCRIPT_ARABIC {
                SCRIPT_JUSTIFY_ARABIC_BLANK
            } else {
                SCRIPT_JUSTIFY_BLANK
            }
        } else if script == SCRIPT_ARABIC && !comb {
            let form = if sa.f_no_glyph_index() {
                arabic_shape_code(chars, i, ch, sa.word0 & 0x1000 != 0, sa.word0 & 0x2000 != 0)
            } else {
                ch
            };
            arabic_justification(chars[i], form)
        } else if script_props(script).needs_char_justify() && !comb {
            SCRIPT_JUSTIFY_CHARACTER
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
        // A cluster points to its first visual glyph. Combining marks
        // precede their base in this reversed run.
        let mut start = 0usize;
        while start < log_clust.len() {
            let mut end = start + 1;
            while end < log_clust.len() && log_clust[end] == log_clust[start] {
                end += 1;
            }
            log_clust[start..end].fill((g_len - end) as u16);
            start = end;
        }
    }

    (logical_glyphs, log_clust, logical_vis)
}

unsafe fn shape_for_font(
    hdc: usize,
    cache: &ScriptCacheData,
    chars: &[u16],
    sa: &mut SCRIPT_ANALYSIS,
) -> Result<(Vec<u16>, Vec<u16>, Vec<SCRIPT_VISATTR>), HRESULT> {
    let (mut codes, mut clusters, mut vis) = shape_chars_core(chars, sa);
    // A visual-order reversal reverses characters, never the two code
    // units of a single supplementary character.
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    for i in 1..chars.len() {
        if (0xd800..=0xdbff).contains(&chars[i - 1]) && (0xdc00..=0xdfff).contains(&chars[i]) {
            let first = if rtl { chars.len() - i - 1 } else { i - 1 };
            if rtl {
                codes.swap(first, first + 1);
                vis.swap(first, first + 1);
            }
            let mut end = i + 1;
            while end < chars.len() && is_combining_mark(chars[end] as u32) {
                end += 1;
            }
            let start = if rtl { chars.len() - end } else { first };
            clusters[i - 1..end].fill(start as u16);
            vis[first + 1] = SCRIPT_VISATTR::new(SCRIPT_JUSTIFY_NONE, false, false, true);
        }
    }
    if !cache.indexed || sa.f_no_glyph_index() {
        sa.set_f_no_glyph_index(true);
        return Ok((codes, clusters, vis));
    }

    // The script helper supplies transformed characters (mirroring,
    // numeral substitution and contextual Arabic forms). Glyph-index
    // runs must use the same physical font mapping as ScriptGetCMap.
    let (mut glyphs, _) = cache.map_chars(hdc, &codes)?;
    if codes.iter().any(|u| (0xd800..=0xdbff).contains(u)) {
        let mut index_map = Vec::with_capacity(codes.len());
        let mut read = 0;
        let mut written = 0;
        while read < codes.len() {
            let paired = (0xd800..=0xdbff).contains(&codes[read])
                && codes
                    .get(read + 1)
                    .is_some_and(|u| (0xdc00..=0xdfff).contains(u));
            glyphs[written] = glyphs[read];
            vis[written] = vis[read];
            index_map.push(written as u16);
            if paired {
                index_map.push(written as u16);
            }
            written += 1;
            read += if paired { 2 } else { 1 };
        }
        glyphs.truncate(written);
        vis.truncate(written);
        for c in &mut clusters {
            *c = index_map[*c as usize];
        }
    }
    Ok((glyphs, clusters, vis))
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
    if c_chars > u16::MAX as i32 {
        // SCRIPT_ITEM clusters are WORD indices.
        return E_OUTOFMEMORY;
    }
    if !gdi32::guest_buffer(chars, c_chars as usize, false)
        || !gdi32::guest_buffer(psa, 1, true)
        || !gdi32::guest_buffer(log_clust, c_chars as usize, true)
        || !gdi32::guest_buffer(pc_glyphs, 1, true)
    {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let mut sa = psa.read_unaligned();
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let (glyphs, clust, vis) = match shape_for_font(hdc, &cache, &slice, &mut sa) {
        Ok(shaped) => shaped,
        Err(hr) => return hr,
    };
    if glyphs.len() > c_max_glyphs as usize {
        return E_OUTOFMEMORY;
    }
    if !gdi32::guest_buffer(out_glyphs, glyphs.len(), true)
        || !gdi32::guest_buffer(psva, glyphs.len(), true)
    {
        return E_INVALIDARG;
    }
    psa.write_unaligned(sa);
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
    tag_script: u32,
    tag_lang_sys: u32,
    rc_range_chars: *const i32,
    rp_range_props: *const *const c_void,
    c_ranges: i32,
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
        || log_clust.is_null()
        || out_glyphs.is_null()
        || out_glyph_props.is_null()
        || pc_glyphs.is_null()
        || c_chars < 0
        || c_max_glyphs < 0
    {
        return E_INVALIDARG;
    }
    if c_chars > u16::MAX as i32 {
        // SCRIPT_ITEM clusters are WORD indices.
        return E_OUTOFMEMORY;
    }
    if !gdi32::guest_buffer(chars, c_chars as usize, false)
        || (!psa.is_null() && !gdi32::guest_buffer(psa, 1, true))
        || !gdi32::guest_buffer(log_clust, c_chars as usize, true)
        || !gdi32::guest_buffer(pc_glyphs, 1, true)
        || (!p_char_props.is_null() && !gdi32::guest_buffer(p_char_props, c_chars as usize, true))
    {
        return E_INVALIDARG;
    }
    let mut sa = if psa.is_null() {
        SCRIPT_ANALYSIS::default()
    } else {
        psa.read_unaligned()
    };
    let script = if tag_script == 0 {
        script_ot_tag(sa.script())
    } else {
        tag_script
    };
    let features = match opentype::Features::read(
        script,
        tag_lang_sys,
        rc_range_chars,
        rp_range_props,
        c_ranges,
        c_chars as usize,
    ) {
        Ok(features) => features,
        Err(hr) => return hr,
    };
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let slice = strings::read_wide_slice(chars, c_chars as usize);
    let (mut glyphs, mut clust, mut vis) = match shape_for_font(hdc, &cache, &slice, &mut sa) {
        Ok(shaped) => shaped,
        Err(hr) => return hr,
    };
    if features.active()
        && !sa.f_no_glyph_index()
        && (psa.is_null() || sa.script() != SCRIPT_UNDEFINED)
    {
        let rtl = sa.f_rtl() && !sa.f_logical_order();
        if let Err(hr) = cache.layout(hdc).and_then(|layout| {
            layout.substitute_ranges(&features, &mut glyphs, &mut clust, &mut vis, rtl)
        }) {
            return hr;
        }
        if sa.script() == SCRIPT_ARABIC {
            for i in 1..slice.len() {
                if clust[i - 1] == clust[i]
                    && (i == 1 || clust[i - 2] != clust[i])
                    && clust.get(i + 1).copied() != Some(clust[i])
                    && matches!(
                        (slice[i - 1], slice[i]),
                        (0x0628, 0x0631) | (0x0631, 0x0628)
                    )
                {
                    let glyph = &mut vis[clust[i] as usize];
                    glyph.bits = (glyph.bits & !0xf) | SCRIPT_JUSTIFY_ARABIC_BARA;
                }
            }
        }
    }
    if glyphs.len() > c_max_glyphs as usize {
        return E_OUTOFMEMORY;
    }
    if !gdi32::guest_buffer(out_glyphs, glyphs.len(), true)
        || !gdi32::guest_buffer(out_glyph_props, glyphs.len(), true)
    {
        return E_INVALIDARG;
    }
    if !psa.is_null() {
        psa.write_unaligned(sa);
    }
    for (i, &g) in glyphs.iter().enumerate() {
        out_glyphs.add(i).write_unaligned(g);
        out_glyph_props.add(i).write_unaligned(SCRIPT_GLYPHPROP {
            sva: vis[i],
            reserved: 0,
        });
    }
    for (i, &c) in clust.iter().enumerate() {
        log_clust.add(i).write_unaligned(c);
        if !p_char_props.is_null() {
            let alone = !is_combining_mark(slice[i] as u32)
                && (i == 0 || clust[i - 1] != c)
                && clust.get(i + 1).copied() != Some(c);
            p_char_props.add(i).write_unaligned(SCRIPT_CHARPROP {
                bits: u16::from(alone),
            });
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
    psa: *mut SCRIPT_ANALYSIS,
    pi_advance: *mut i32,
    p_goffset: *mut GOFFSET,
    p_abc: *mut ABC,
) -> HRESULT {
    place_run(
        hdc, psc, glyphs, c_glyphs, psva, psa, pi_advance, p_goffset, p_abc, None,
    )
}

unsafe fn place_run(
    hdc: usize,
    psc: *mut *mut c_void,
    glyphs: *const u16,
    c_glyphs: i32,
    psva: *const SCRIPT_VISATTR,
    psa: *const SCRIPT_ANALYSIS,
    pi_advance: *mut i32,
    p_goffset: *mut GOFFSET,
    p_abc: *mut ABC,
    adjustments: Option<&[[i32; 3]]>,
) -> HRESULT {
    if glyphs.is_null()
        || psva.is_null()
        || pi_advance.is_null()
        || c_glyphs < 0
        || !gdi32::guest_buffer(glyphs, c_glyphs as usize, false)
        || !gdi32::guest_buffer(psva, c_glyphs as usize, false)
        || !gdi32::guest_buffer(psa, 1, false)
        || !gdi32::guest_buffer(pi_advance, c_glyphs as usize, true)
        || (!p_goffset.is_null() && !gdi32::guest_buffer(p_goffset, c_glyphs as usize, true))
        || (!p_abc.is_null() && !gdi32::guest_buffer(p_abc, 1, true))
    {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    // A and C are the side bearings of the whole inked run. Interior
    // bearings affect the pen position but are not run overhangs. GPOS
    // offsets move ink, while its advances move the next glyph's origin.
    let mut pen = 0i64;
    let mut ink: Option<(i64, i64)> = None;
    let mut placed = Vec::new();
    if placed.try_reserve_exact(c_glyphs as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    let analysis = psa.read_unaligned();
    let characters = analysis.f_no_glyph_index();
    let reverse = analysis.f_rtl() && analysis.f_logical_order();
    let mut ids = [0u16; 1024];
    for start in (0..c_glyphs as usize).step_by(ids.len()) {
        let n = (c_glyphs as usize - start).min(ids.len());
        for (i, g) in ids[..n].iter_mut().enumerate() {
            *g = glyphs.add(start + i).read_unaligned();
        }
        let physical = if cache.indexed {
            let mapped;
            let indices = if characters {
                mapped = match cache.map_chars(hdc, &ids[..n]) {
                    Ok((glyphs, _)) => glyphs,
                    Err(hr) => return hr,
                };
                &mapped[..]
            } else {
                &ids[..n]
            };
            match cache.glyph_abc(hdc, indices) {
                Ok(widths) => Some(widths),
                Err(hr) => return hr,
            }
        } else {
            None
        };
        for (i, &g) in ids[..n].iter().enumerate() {
            let va = psva.add(start + i).read_unaligned();
            let width = if va.f_zero_width() && !va.f_diacritic() {
                ABC::default()
            } else if let Some(widths) = &physical {
                widths[i]
            } else {
                ABC {
                    abc_b: cache.glyph_advance(hdc, g).max(0) as u32,
                    ..ABC::default()
                }
            };
            let [du, dv, extra] = adjustments.map_or([0; 3], |values| values[start + i]);
            let advance = if va.f_zero_width() {
                0
            } else {
                width.advance()
            };
            let advance = advance.saturating_add(extra);
            if width.abc_b > 0 {
                let origin = if reverse {
                    -pen - i64::from(advance) - i64::from(du)
                } else {
                    pen + i64::from(du)
                };
                let left = origin + i64::from(width.abc_a);
                let right = left + i64::from(width.abc_b);
                ink = Some(ink.map_or((left, right), |(a, b)| (a.min(left), b.max(right))));
            }
            placed.push((advance, GOFFSET { du, dv }));
            pen += i64::from(advance);
        }
    }
    if !p_abc.is_null() {
        let (left, right) = ink
            .map(|(l, r)| if reverse { (l + pen, r + pen) } else { (l, r) })
            .unwrap_or((0, 0));
        let (Ok(abc_a), Ok(abc_b), Ok(abc_c)) = (
            i32::try_from(left),
            u32::try_from(right - left),
            i32::try_from(pen - right),
        ) else {
            return E_FAIL;
        };
        p_abc.write_unaligned(ABC {
            abc_a,
            abc_b,
            abc_c,
        });
    }
    // A cache miss late in a run must not expose a partial set of widths.
    for (index, (advance, offset)) in placed.into_iter().enumerate() {
        pi_advance.add(index).write_unaligned(advance);
        if !p_goffset.is_null() {
            p_goffset.add(index).write_unaligned(offset);
        }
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
    let tag_script = args.add(3).read_unaligned() as u32;
    let language = args.add(4).read_unaligned() as u32;
    let lengths = args.add(5).read_unaligned() as *const i32;
    let props = args.add(6).read_unaligned() as *const *const c_void;
    let ranges = args.add(7).read_unaligned() as i32;
    let chars = args.add(8).read_unaligned() as *const u16;
    let clusters = args.add(9).read_unaligned() as *const u16;
    let char_props = args.add(10).read_unaligned() as *const SCRIPT_CHARPROP;
    let c_chars = args.add(11).read_unaligned() as i32;
    let glyphs = std::ptr::read_unaligned(args.add(12)) as usize as *const u16;
    let p_glyph_props = std::ptr::read_unaligned(args.add(13)) as usize as *const SCRIPT_GLYPHPROP;
    let c_glyphs = std::ptr::read_unaligned(args.add(14)) as i32;
    let pi_advance = std::ptr::read_unaligned(args.add(15)) as usize as *mut i32;
    let p_goffset = std::ptr::read_unaligned(args.add(16)) as usize as *mut GOFFSET;
    let p_abc = std::ptr::read_unaligned(args.add(17)) as usize as *mut ABC;
    if glyphs.is_null()
        || p_glyph_props.is_null()
        || pi_advance.is_null()
        || c_glyphs < 0
        || c_chars < 0
    {
        return E_INVALIDARG;
    }
    if c_glyphs > u16::MAX as i32 || c_chars > u16::MAX as i32 {
        return E_OUTOFMEMORY;
    }
    if !gdi32::guest_buffer(glyphs, c_glyphs as usize, false)
        || !gdi32::guest_buffer(p_glyph_props, c_glyphs as usize, false)
        || (!psa.is_null() && !gdi32::guest_buffer(psa, 1, false))
        || (ranges != 0
            && (!gdi32::guest_buffer(clusters, c_chars as usize, false)
                || !gdi32::guest_buffer(chars, c_chars as usize, false)
                || (!char_props.is_null()
                    && !gdi32::guest_buffer(char_props, c_chars as usize, false))))
    {
        return E_INVALIDARG;
    }
    let sa = if psa.is_null() {
        SCRIPT_ANALYSIS::default()
    } else {
        psa.read_unaligned()
    };
    let script = if tag_script == 0 {
        script_ot_tag(sa.script())
    } else {
        tag_script
    };
    let features = match opentype::Features::read(
        script,
        language,
        lengths,
        props,
        ranges,
        c_chars as usize,
    ) {
        Ok(features) => features,
        Err(hr) => return hr,
    };
    let vis = (0..c_glyphs as usize)
        .map(|i| p_glyph_props.add(i).read_unaligned().sva)
        .collect::<Vec<_>>();
    let adjustments = if features.active()
        && !sa.f_no_glyph_index()
        && (psa.is_null() || sa.script() != SCRIPT_UNDEFINED)
    {
        let cache = match ensure_cache(hdc, psc) {
            Ok(cache) => cache,
            Err(hr) => return hr,
        };
        let ids = strings::read_wide_slice(glyphs, c_glyphs as usize);
        let log = strings::read_wide_slice(clusters, c_chars as usize);
        let rtl = sa.f_rtl() && !sa.f_logical_order();
        match cache.layout(hdc).and_then(|layout| {
            let widths = cache.glyph_abc(hdc, &ids)?;
            let reverse = sa.f_rtl() && sa.f_logical_order();
            layout.position_run(
                &features,
                &ids,
                &log,
                &vis,
                rtl,
                cache.height,
                Some(opentype::PlacementInfo {
                    widths: &widths,
                    chars: &strings::read_wide_slice(chars, c_chars as usize),
                    reverse,
                }),
            )
        }) {
            Ok(values) => Some(values),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    place_run(
        hdc,
        psc,
        glyphs,
        c_glyphs,
        vis.as_ptr(),
        &sa,
        pi_advance,
        p_goffset,
        p_abc,
        adjustments.as_deref(),
    )
}

// Each logical character points to the lowest *visual* glyph in
// its cluster. Reject overlapping or out-of-range input before staging
// the user buffers so width application can safely alias its input.
struct LogicalRun {
    rtl: bool,
    snap: bool,
    spans: Vec<ClusterSpan>,
    width: i32,
    advances: Vec<i32>,
}

unsafe fn logical_run(
    psa: *const SCRIPT_ANALYSIS,
    c_chars: i32,
    c_glyphs: i32,
    log_clust: *const u16,
    advance: *const i32,
) -> Result<LogicalRun, HRESULT> {
    if c_chars < 0
        || c_glyphs < 0
        || log_clust.is_null()
        || advance.is_null()
        || !gdi32::guest_buffer(psa, 1, false)
    {
        return Err(E_INVALIDARG);
    }
    if c_chars > u16::MAX as i32 || c_glyphs > u16::MAX as i32 {
        return Err(E_OUTOFMEMORY);
    }
    let (chars, glyphs) = (c_chars as usize, c_glyphs as usize);
    if !gdi32::guest_buffer(log_clust, chars, false) || !gdi32::guest_buffer(advance, glyphs, false)
    {
        return Err(E_INVALIDARG);
    }
    let sa = psa.read_unaligned();
    let rtl = sa.f_rtl() && !sa.f_logical_order();
    let log = strings::read_wide_slice(log_clust, chars);
    if !log.is_empty()
        && (log.iter().any(|&g| g as usize >= glyphs)
            || if rtl {
                log.last() != Some(&0) || !log.iter().rev().is_sorted()
            } else {
                log[0] != 0 || !log.is_sorted()
            })
    {
        return Err(E_INVALIDARG);
    }
    let advances = (0..glyphs)
        .map(|i| advance.add(i).read_unaligned())
        .collect::<Vec<_>>();
    let (spans, width) = compute_cluster_spans(chars, glyphs, &log, &advances, rtl);
    // ScriptCPtoX and ScriptXtoCP interpolate Arabic and Hebrew carets
    // but snap Thai and Indic carets to the requested cluster edge.
    let snap = script_props(sa.script()).needs_caret_info() && sa.script() != SCRIPT_HEBREW;
    Ok(LogicalRun {
        rtl,
        snap,
        spans,
        width,
        advances,
    })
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
    if !gdi32::guest_buffer(pi_x, 1, true) {
        return E_INVALIDARG;
    }
    let run = match logical_run(psa, c_chars, c_glyphs, pw_log_clust, pi_advance) {
        Ok(run) => run,
        Err(hr) => return hr,
    };
    let x = if c_chars == 0 {
        0
    } else if i_cp < 0 {
        if run.rtl {
            run.width
        } else {
            0
        }
    } else if i_cp >= c_chars {
        if run.rtl {
            0
        } else {
            run.width
        }
    } else {
        let cp = i_cp as usize;
        let sp = &run.spans[run
            .spans
            .partition_point(|s| s.char_start + s.char_count <= cp)];
        let (start, end) = if run.rtl {
            (sp.x_right, sp.x_left)
        } else {
            (sp.x_left, sp.x_right)
        };
        if run.snap {
            if f_trailing != FALSE {
                end
            } else {
                start
            }
        } else {
            let position = cp - sp.char_start + usize::from(f_trailing != FALSE);
            let distance = (i64::from(end) - i64::from(start)) * position as i64;
            (i64::from(start) + distance / sp.char_count as i64) as i32
        }
    };
    pi_x.write_unaligned(x);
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
    if !gdi32::guest_buffer(pi_cp, 1, true) || !gdi32::guest_buffer(pi_trailing, 1, true) {
        return E_INVALIDARG;
    }
    let run = match logical_run(psa, c_chars, c_glyphs, pw_log_clust, pi_advance) {
        Ok(run) => run,
        Err(hr) => return hr,
    };
    let (cp, trailing) = if c_chars == 0 {
        (0, 0)
    } else if i_x < 0 || i_x >= run.width {
        if (i_x < 0) != run.rtl {
            (-1, 1)
        } else {
            (c_chars, 0)
        }
    } else if let Some(sp) = run
        .spans
        .iter()
        .find(|s| i_x >= s.x_left && i_x < s.x_right)
    {
        let width = i64::from(sp.x_right) - i64::from(sp.x_left);
        let local = if run.rtl {
            i64::from(sp.x_right) - i64::from(i_x)
        } else {
            i64::from(i_x) - i64::from(sp.x_left)
        };
        if run.snap {
            let tr = if 2 * local >= width {
                sp.char_count as i32
            } else {
                0
            };
            (sp.char_start as i32, tr)
        } else {
            // An exact hit at the left edge of an RTL cluster is the
            // trailing edge of its last character, not the next cluster.
            let scaled = local * sp.char_count as i64;
            let index = (scaled / width).min(sp.char_count as i64 - 1);
            let tr = i32::from((scaled - index * width) * 2 >= width);
            (sp.char_start as i32 + index as i32, tr)
        }
    } else {
        return E_INVALIDARG;
    };
    pi_cp.write_unaligned(cp);
    pi_trailing.write_unaligned(trailing);
    S_OK
}

pub unsafe extern "win64" fn ScriptGetLogicalWidths(
    psa: *const SCRIPT_ANALYSIS,
    c_chars: i32,
    c_glyphs: i32,
    pi_glyph_width: *const i32,
    pw_log_clust: *const u16,
    psva: *const SCRIPT_VISATTR,
    pi_dx: *mut i32,
) -> HRESULT {
    let run = match logical_run(psa, c_chars, c_glyphs, pw_log_clust, pi_glyph_width) {
        Ok(run) => run,
        Err(hr) => return hr,
    };
    if pi_dx.is_null()
        || !gdi32::guest_buffer(pi_dx, c_chars as usize, true)
        || (!psva.is_null() && !gdi32::guest_buffer(psva, c_glyphs as usize, false))
    {
        return E_INVALIDARG;
    }

    // SCRIPT_VISATTR defines the glyph boundaries independently of the
    // character map. For LTR a cluster includes the following glyphs
    // without fClusterStart, even if another character points to one of
    // them. Compute suffixes once, including negative advances.
    let mut visual = vec![0i64; run.advances.len()];
    if !psva.is_null() && !run.rtl {
        let mut width = 0i64;
        for (i, &advance) in run.advances.iter().enumerate().rev() {
            width += i64::from(advance);
            visual[i] = width;
            if psva.add(i).read_unaligned().f_cluster_start() {
                width = 0;
            }
        }
    }
    let mut output = Vec::with_capacity(c_chars as usize);
    for sp in &run.spans {
        let width = if psva.is_null() || run.rtl {
            run.advances[sp.glyphs.clone()]
                .iter()
                .copied()
                .map(i64::from)
                .sum()
        } else {
            visual[sp.glyphs.start]
        };
        let count = sp.char_count as i64;
        let base = width / count;
        let rem = width % count;
        for k in 0..count {
            let Ok(value) = i32::try_from(base + if k < rem.abs() { rem.signum() } else { 0 })
            else {
                return E_INVALIDARG;
            };
            output.push(value);
        }
    }
    for (i, value) in output.into_iter().enumerate() {
        pi_dx.add(i).write_unaligned(value);
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptApplyLogicalWidth(
    pi_dx: *const i32,
    c_chars: i32,
    c_glyphs: i32,
    pw_log_clust: *const u16,
    psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    psa: *const SCRIPT_ANALYSIS,
    p_abc: *mut ABC,
    pi_justify: *mut i32,
) -> HRESULT {
    let LogicalRun {
        spans,
        mut advances,
        ..
    } = match logical_run(psa, c_chars, c_glyphs, pw_log_clust, pi_advance) {
        Ok(run) => run,
        Err(hr) => return hr,
    };
    if pi_dx.is_null()
        || pi_justify.is_null()
        || !gdi32::guest_buffer(pi_dx, c_chars as usize, false)
        || !gdi32::guest_buffer(pi_justify, c_glyphs as usize, true)
        || (!psva.is_null() && !gdi32::guest_buffer(psva, c_glyphs as usize, false))
        || (!p_abc.is_null()
            && (!gdi32::guest_buffer(p_abc, 1, false) || !gdi32::guest_buffer(p_abc, 1, true)))
    {
        return E_INVALIDARG;
    }

    // Apply each logical cluster's width once, keeping combining marks
    // stationary. Stage changes so piJustify can alias an input array.
    for sp in &spans {
        let target: i64 = (sp.char_start..sp.char_start + sp.char_count)
            .map(|i| i64::from(pi_dx.add(i).read_unaligned()))
            .sum();
        let original: i64 = advances[sp.glyphs.clone()]
            .iter()
            .copied()
            .map(i64::from)
            .sum();
        let base = sp
            .glyphs
            .clone()
            .find(|&i| !psva.is_null() && psva.add(i).read_unaligned().f_cluster_start())
            .or_else(|| sp.glyphs.clone().find(|&i| advances[i] != 0))
            .unwrap_or(sp.glyphs.start);
        let Ok(width) = i32::try_from(i64::from(advances[base]) + target - original) else {
            return E_INVALIDARG;
        };
        advances[base] = width;
    }
    if !p_abc.is_null() {
        let mut abc = p_abc.read_unaligned();
        let total: i64 = advances.iter().copied().map(i64::from).sum();
        // Keep the run's outside bearings when the new cell still
        // accommodates them. An empty ink span has a zero unsigned B.
        let b = (total - i64::from(abc.abc_a) - i64::from(abc.abc_c)).max(0);
        let (Ok(black_box), Ok(trailing)) = (
            u32::try_from(b),
            i32::try_from(total - i64::from(abc.abc_a) - b),
        ) else {
            return E_INVALIDARG;
        };
        abc.abc_b = black_box;
        abc.abc_c = trailing;
        p_abc.write_unaligned(abc);
    }
    for (i, advance) in advances.into_iter().enumerate() {
        pi_justify.add(i).write_unaligned(advance);
    }
    S_OK
}

// Share a requested adjustment while respecting each cell's available
// width. Small cells are exhausted first so the remaining cells can absorb
// the deficit without a negative advance or loss of the requested total.
fn distribute_adjustment(widths: &mut [i32], slots: &mut [usize], change: i64) -> i64 {
    let capacity = |width: i32| {
        if change < 0 {
            i64::from(width.max(0))
        } else {
            i64::from(i32::MAX) - i64::from(width)
        }
    };
    slots.sort_by_key(|&i| capacity(widths[i]));
    let mut remaining = change.abs();
    for (position, &i) in slots.iter().enumerate() {
        let count = (slots.len() - position) as i64;
        let share = ((remaining + count - 1) / count).min(capacity(widths[i]));
        widths[i] = (i64::from(widths[i]) + share * change.signum()) as i32;
        remaining -= share;
    }
    remaining * change.signum()
}

pub unsafe extern "win64" fn ScriptJustify(
    psva: *const SCRIPT_VISATTR,
    pi_advance: *const i32,
    c_glyphs: i32,
    i_dx: i32,
    i_min_kashida: i32,
    pi_justify: *mut i32,
) -> HRESULT {
    if psva.is_null()
        || pi_advance.is_null()
        || pi_justify.is_null()
        || c_glyphs < 0
        || i_min_kashida < 0
    {
        return E_INVALIDARG;
    }
    let n = c_glyphs as usize;
    if !gdi32::guest_buffer(psva, n, false)
        || !gdi32::guest_buffer(pi_advance, n, false)
        || !gdi32::guest_buffer(pi_justify, n, true)
    {
        return E_INVALIDARG;
    }
    let mut widths = Vec::new();
    if widths.try_reserve_exact(n).is_err() {
        return E_OUTOFMEMORY;
    }
    let mut blanks = Vec::new();
    let mut chars = Vec::new();
    let mut stretch = Vec::new();
    let mut best = 0;
    for i in 0..n {
        widths.push(pi_advance.add(i).read_unaligned());
        let va = psva.add(i).read_unaligned();
        if va.f_zero_width() || va.f_diacritic() {
            continue;
        }
        let class = va.justification();
        match class {
            SCRIPT_JUSTIFY_BLANK | SCRIPT_JUSTIFY_ARABIC_BLANK => blanks.push(i),
            SCRIPT_JUSTIFY_CHARACTER => chars.push(i),
            SCRIPT_JUSTIFY_ARABIC_NORMAL..=SCRIPT_JUSTIFY_ARABIC_SEEN_M => {
                if i32::MAX - i_min_kashida.max(1) < widths[i] {
                    continue;
                }
                // Both initial and medial Seen have the highest priority.
                let priority = class.min(SCRIPT_JUSTIFY_ARABIC_SEEN);
                if priority > best {
                    stretch.clear();
                    best = priority;
                }
                if priority == best {
                    stretch.push(i);
                }
            }
            _ => {}
        }
    }
    let mut remainder = i64::from(i_dx);
    if remainder > 0 && !stretch.is_empty() {
        // Each selected site must accommodate a complete glyph.
        let count = stretch
            .len()
            .min(i_dx as usize / i_min_kashida.max(1) as usize);
        remainder = distribute_adjustment(&mut widths, &mut stretch[..count], remainder);
    }
    if remainder != 0 {
        remainder = distribute_adjustment(&mut widths, &mut blanks, remainder);
    }
    if remainder != 0 {
        remainder = distribute_adjustment(&mut widths, &mut chars, remainder);
    }
    if remainder != 0 {
        // With no suitable opportunity Windows copies the original
        // advances and returns S_FALSE. The output may alias the input.
        std::ptr::copy(pi_advance.cast::<u8>(), pi_justify.cast::<u8>(), n * 4);
        return S_FALSE;
    }
    for (i, width) in widths.into_iter().enumerate() {
        pi_justify.add(i).write_unaligned(width);
    }
    S_OK
}

// Adapted from Wine 12.0-rc2 dlls/gdi32/uniscribe/usp10.c,
// Copyright 2005 Steven Edwards for CodeWeavers, 2006 Hans Leidekker,
// 2010 CodeWeavers, Aric Stewart. LGPL-2.1-or-later.
pub unsafe extern "win64" fn ScriptTextOut(
    hdc: usize,
    psc: *mut *mut c_void,
    mut x: i32,
    mut y: i32,
    fu_options: u32,
    lprc: *const RECT,
    psa: *const SCRIPT_ANALYSIS,
    _pwc_reserved: LPCWSTR,
    _i_reserved: isize,
    pw_glyphs: *const u16,
    c_glyphs: isize,
    pi_advance: *const i32,
    pi_justify: *const i32,
    p_goffset: *const GOFFSET,
) -> HRESULT {
    let n = c_glyphs as i32;
    if hdc == 0
        || pw_glyphs.is_null()
        || pi_advance.is_null()
        || !(0..=8192).contains(&n)
        || !gdi32::guest_buffer(psa, 1, false)
        || !gdi32::guest_buffer(pw_glyphs, n as usize, false)
        || !gdi32::guest_buffer(pi_advance, n as usize, false)
        || (!pi_justify.is_null() && !gdi32::guest_buffer(pi_justify, n as usize, false))
        || (!p_goffset.is_null() && !gdi32::guest_buffer(p_goffset, n as usize, false))
    {
        return E_INVALIDARG;
    }
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let sa = psa.read_unaligned();
    let reverse = sa.f_rtl() && sa.f_logical_order();
    let mut options = (fu_options & 6) | 0x1000 | 0x2000; // CLIPPED, OPAQUE, IGNORELANGUAGE, PDY
    if cache.indexed && !sa.f_no_glyph_index() {
        options |= 0x10; // ETO_GLYPH_INDEX
    }
    let n = n as usize;
    let mut ordered = Vec::with_capacity(n);
    let mut dx = Vec::<i32>::with_capacity(2 * n);
    let indexed = options & 0x10 != 0;
    let kashida = if indexed {
        cache.sfp.wg_kashida
    } else {
        0x0640
    };
    let blank = if indexed { cache.sfp.wg_blank } else { 0x20 };
    let kashida_width = cache.sfp.i_kashida_width;
    for i in 0..n {
        let src = if reverse { n - 1 - i } else { i };
        let glyph = pw_glyphs.add(src).read_unaligned();
        ordered.push(glyph);
        let advance = pi_advance.add(src).read_unaligned();
        let width = if pi_justify.is_null() {
            advance
        } else {
            pi_justify.add(src).read_unaligned()
        };
        let mut offset = if p_goffset.is_null() {
            GOFFSET::default()
        } else {
            p_goffset.add(src).read_unaligned()
        };
        if reverse {
            offset.du = offset.du.saturating_neg();
        }
        let extra = width.saturating_sub(advance);
        let elongate = sa.script() == SCRIPT_ARABIC
            && cache.indexed
            && kashida != 0
            && kashida_width > 0
            && extra >= kashida_width
            && glyph != blank
            && glyph != 0;
        if sa.f_rtl() && !elongate {
            // The right edge of an RTL glyph stays against the leading
            // edge of its cell when justification changes that cell.
            offset.du = offset.du.saturating_add(width.saturating_sub(advance));
        }
        // ExtTextOutW expects relative displacements. Move this glyph
        // by its offset and cancel it before placing the following glyph.
        if i == 0 {
            x = x.saturating_add(offset.du);
            y = y.saturating_add(offset.dv);
        } else {
            let last = dx.len() - 2;
            dx[last] = dx[last].saturating_add(offset.du);
            dx[last + 1] = dx[last + 1].saturating_add(offset.dv);
        }
        let step = if elongate { advance } else { width };
        dx.push(step.saturating_sub(offset.du));
        dx.push(offset.dv.saturating_neg());
        if elongate {
            // Extenders belong to the visual right of the glyph. Overlap
            // the final pair when the requested gap is not an integral
            // number of kashidas. Their combined advance remains exact.
            let copies = (extra as usize).div_ceil(kashida_width as usize);
            if ordered.len() + copies + n - i - 1 > 8192 {
                return E_OUTOFMEMORY;
            }
            let mut remaining = extra;
            for part in 0..copies {
                let increment = if part + 1 == copies {
                    remaining
                } else {
                    (remaining - kashida_width).min(kashida_width)
                };
                ordered.push(kashida);
                dx.extend_from_slice(&[increment, 0]);
                remaining -= increment;
            }
        }
    }
    let ok = gdi32::ExtTextOutW(
        hdc,
        x,
        y,
        options,
        lprc.cast(),
        ordered.as_ptr(),
        ordered.len() as u32,
        dx.as_ptr(),
    );
    if ok != FALSE {
        S_OK
    } else {
        S_FALSE
    }
}

// ScriptStringAnalyse uses a one-unit input for SSA_PASSWORD. Reading
// cString units before duplicating the mask would run beyond that buffer.
unsafe fn string_input(
    input: *const c_void,
    count: i32,
    charset: i32,
    password: bool,
) -> Result<Vec<u16>, HRESULT> {
    use crate::kernel32::string::{mb_to_wide, GetACP, GetOEMCP, IsDBCSLeadByteEx};
    if count <= 0 || input.is_null() {
        return Err(E_INVALIDARG);
    }
    if password && count > u16::MAX as i32 {
        // A single repeated character forms one WORD-indexed run.
        return Err(E_OUTOFMEMORY);
    }
    let n = if password { 1 } else { count as usize };
    let mut result = if charset == -1 {
        let p = input.cast::<u16>();
        if !gdi32::guest_buffer(p, n, false) {
            return Err(E_INVALIDARG);
        }
        strings::read_wide_slice(p, n)
    } else {
        let cp = match charset {
            1 => GetACP(),
            255 => GetOEMCP(),
            0..=254 => {
                let mut info = [0u32; 8];
                if gdi32::TranslateCharsetInfo(charset as usize as *const u32, info.as_mut_ptr(), 1)
                    == FALSE
                {
                    return Err(E_INVALIDARG);
                }
                info[1]
            }
            _ => return Err(E_INVALIDARG),
        };
        let p = input.cast::<u8>();
        if !gdi32::guest_buffer(p, n, false) {
            return Err(E_INVALIDARG);
        }
        let bytes = if password && IsDBCSLeadByteEx(cp, p.read()) != FALSE {
            if !gdi32::guest_buffer(p, 2, false) {
                return Err(E_INVALIDARG);
            }
            2
        } else {
            n
        };
        mb_to_wide(cp, 0, std::slice::from_raw_parts(p, bytes)).map_err(|_| E_INVALIDARG)?
    };
    if password {
        if result.len() != 1 {
            return Err(E_INVALIDARG);
        }
        result.resize(count as usize, result[0]);
    }
    Ok(result)
}

struct TabStops {
    origin: i64,
    default: i64,
    stops: Vec<(i64, bool)>,
}

impl TabStops {
    unsafe fn read(def: *const SCRIPT_TABDEF, average: i32) -> Result<Self, HRESULT> {
        let average = i64::from(average.max(1));
        let default = average * 8;
        if def.is_null() {
            return Ok(Self {
                origin: 0,
                default,
                stops: Vec::new(),
            });
        }
        if !gdi32::guest_buffer(def, 1, false) {
            return Err(E_INVALIDARG);
        }
        let def = def.read_unaligned();
        if def.c_tab_stops < 0
            || def.i_scale < 0
            || !gdi32::guest_buffer(def.p_tab_stops, def.c_tab_stops as usize, false)
        {
            return Err(E_INVALIDARG);
        }
        let scaled = |value: i32| {
            let v = i64::from(value);
            if def.i_scale == 0 {
                v * average
            } else {
                (v * i64::from(def.i_scale)) / 4
            }
        };
        let mut stops = Vec::new();
        let mut previous = 0i64;
        for i in 0..def.c_tab_stops as usize {
            let raw = def.p_tab_stops.add(i).read_unaligned();
            let pos = scaled(raw).abs();
            if pos <= previous {
                return Err(E_INVALIDARG);
            }
            previous = pos;
            stops.push((pos, raw < 0));
        }
        Ok(Self {
            origin: scaled(def.i_tab_origin),
            default,
            stops,
        })
    }

    // Negative stops align the far edge of the following field. Single
    // stops repeat, while an explicit list falls back to the default grid.
    fn advance(&self, x: i32, following: i32) -> i32 {
        let at = i64::from(x) + self.origin;
        let field = i64::from(following.max(0));
        let width = match self.stops.as_slice() {
            [] => self.default - at.rem_euclid(self.default),
            [(step, far)] => step - (at + if *far { field } else { 0 }).rem_euclid(*step),
            stops => {
                let next = stops.partition_point(|&(pos, _)| pos <= at);
                let found = stops[next..].iter().find_map(|&(pos, far)| {
                    let remaining = pos - at - if far { field } else { 0 };
                    (remaining > 0).then_some(remaining)
                });
                found.unwrap_or_else(|| {
                    let last = stops.last().unwrap().0;
                    if at < last {
                        last - at + self.default
                    } else {
                        self.default - (at - last).rem_euclid(self.default)
                    }
                })
            }
        };
        width.min(i32::MAX as i64) as i32
    }
}

impl AnalyzedRun {
    fn update_width(&mut self) -> i32 {
        let width = self
            .advances
            .iter()
            .fold(0i32, |acc, &advance| acc.saturating_add(advance.max(0)));
        self.width = width;
        width
    }

    fn rtl(&self) -> bool {
        self.item.a.f_rtl() && !self.item.a.f_logical_order()
    }

    fn spans(&self) -> Vec<ClusterSpan> {
        compute_cluster_spans(
            self.char_len,
            self.glyphs.len(),
            &self.log_clust,
            &self.advances,
            self.rtl(),
        )
        .0
    }

    fn keep_prefix(&mut self, count: usize) {
        if count >= self.char_len {
            return;
        }
        if self.rtl() {
            let skip = if count == 0 {
                self.glyphs.len()
            } else {
                self.log_clust[count - 1] as usize
            };
            self.glyphs.drain(..skip);
            self.advances.drain(..skip);
            self.goffsets.drain(..skip);
            self.visattr.drain(..skip);
            for c in &mut self.log_clust[..count] {
                *c -= skip as u16;
            }
        } else {
            let keep = self.log_clust[count] as usize;
            self.glyphs.truncate(keep);
            self.advances.truncate(keep);
            self.goffsets.truncate(keep);
            self.visattr.truncate(keep);
        }
        self.char_len = count;
        self.log_clust.truncate(count);
        self.update_width();
    }
}

fn expand_tabs(tabs: &TabStops, runs: &mut [AnalyzedRun], chars: &[u16], blank: u16) {
    let mut gaps = Vec::new();
    let mut field = 0i32;
    for (i, run) in runs.iter().enumerate() {
        for span in run.spans() {
            if chars[run.item.i_char_pos as usize + span.char_start] == 9 {
                gaps.push((i, run.log_clust[span.char_start] as usize, field));
                field = 0;
            } else {
                field = field.saturating_add(span.x_right.saturating_sub(span.x_left));
            }
        }
    }
    let mut x = 0i32;
    for (i, &(run, glyph, before)) in gaps.iter().enumerate() {
        let run = &mut runs[run];
        let following = gaps.get(i + 1).map_or(field, |gap| gap.2);
        x = x.saturating_add(before);
        let advance = tabs.advance(x, following);
        run.advances[glyph] = advance;
        run.glyphs[glyph] = if run.item.a.f_no_glyph_index() {
            0x20
        } else {
            blank
        };
        x = x.saturating_add(advance);
    }
}

// Trim the glyphs and the per-character maps together. Reporting a short
// pcOutChars alone would still paint and export the hidden suffix.
fn clip_runs(runs: &mut Vec<AnalyzedRun>, limit: i32) {
    let mut width = 0i32;
    for (index, run) in runs.iter_mut().enumerate() {
        let next = width.saturating_add(run.width);
        if next <= limit {
            width = next;
            continue;
        }
        let mut accepted = 0;
        for span in run.spans() {
            let next = width.saturating_add(span.x_right.saturating_sub(span.x_left));
            if next > limit {
                break;
            }
            width = next;
            accepted += span.char_count;
        }
        run.keep_prefix(accepted);
        runs.truncate(index + usize::from(accepted != 0));
        break;
    }
}

fn fit_runs(runs: &mut [AnalyzedRun], target: i32) {
    let mut total = 0i64;
    let mut spaces = Vec::new();
    let mut others = Vec::new();
    for (r, run) in runs.iter().enumerate() {
        for (g, (&advance, vis)) in run.advances.iter().zip(&run.visattr).enumerate() {
            if advance <= 0 {
                continue;
            }
            total += i64::from(advance);
            if matches!(
                vis.justification(),
                SCRIPT_JUSTIFY_BLANK | SCRIPT_JUSTIFY_ARABIC_BLANK
            ) {
                spaces.push((r, g));
            } else {
                others.push((r, g));
            }
        }
    }
    let mut delta = i64::from(target) - total;
    // Prefer spaces. If they cannot absorb contraction, scale the rest
    // proportionally using cumulative integer rounding to hit the target.
    for indices in [spaces, others] {
        if delta == 0 {
            break;
        }
        let width = indices
            .iter()
            .map(|&(r, g)| i64::from(runs[r].advances[g]))
            .sum::<i64>();
        if width == 0 {
            continue;
        }
        let change = delta.max(-width);
        let mut sum = 0i64;
        let mut assigned = 0i64;
        for (r, g) in indices {
            let advance = &mut runs[r].advances[g];
            sum += i64::from(*advance);
            let target = (sum as i128 * change as i128 / width as i128) as i64;
            *advance = advance.saturating_add((target - assigned) as i32);
            assigned = target;
        }
        delta -= change;
    }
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
    p_tabdef: *const SCRIPT_TABDEF,
    _pb_in_class: *const u8,
    pssa: *mut *mut c_void,
) -> HRESULT {
    if !gdi32::guest_buffer(pssa, 1, true) {
        return E_INVALIDARG;
    }
    pssa.write_unaligned(std::ptr::null_mut());
    if p_string.is_null()
        || c_string <= 0
        || (!ps_control.is_null() && !gdi32::guest_buffer(ps_control, 1, false))
        || (!ps_state.is_null() && !gdi32::guest_buffer(ps_state, 1, false))
    {
        return E_INVALIDARG;
    }
    if (dw_flags & SSA_GLYPHS) != 0 && hdc == 0 {
        return E_PENDING;
    }
    if hdc != 0 && gdi32::GetCurrentObject(hdc, 6) == 0 {
        return E_INVALIDARG;
    }
    let password = dw_flags & SSA_PASSWORD != 0;
    let mut chars = match string_input(p_string, c_string, i_charset, password) {
        Ok(chars) => chars,
        Err(hr) => return hr,
    };
    if !pi_dx.is_null() && !gdi32::guest_buffer(pi_dx, chars.len(), false) {
        return E_INVALIDARG;
    }
    let mut logical_dx = Vec::new();
    if !password && (dw_flags & (SSA_HOTKEY | SSA_HIDEHOTKEY)) != 0 {
        // Strip single '&' accelerator prefix (preserving '&&' as '&').
        let mut stripped = Vec::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == b'&' as u16 {
                if i + 1 < chars.len() && chars[i + 1] == b'&' as u16 {
                    if !pi_dx.is_null() {
                        logical_dx.push(pi_dx.add(i + 1).read_unaligned());
                    }
                    stripped.push(b'&' as u16);
                    i += 2;
                } else {
                    i += 1;
                }
            } else {
                if !pi_dx.is_null() {
                    logical_dx.push(pi_dx.add(i).read_unaligned());
                }
                stripped.push(chars[i]);
                i += 1;
            }
        }
        chars = stripped;
    }

    let pi_dx = if logical_dx.is_empty() {
        pi_dx
    } else {
        logical_dx.as_ptr()
    };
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

    let cache = Arc::new(ScriptCacheData::from_hdc(hdc));
    let tabs = if dw_flags & SSA_TAB != 0 {
        match TabStops::read(p_tabdef, cache.ave_char_width) {
            Ok(tabs) => Some(tabs),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let mut cache_ptr = register_cache(&mut script_caches().lock().unwrap(), &cache);
    let line_height = cache.height;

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

    for (idx, &(start, sa)) in raw_items.iter().enumerate() {
        let end = raw_items.get(idx + 1).map(|x| x.0).unwrap_or(chars.len());
        let run_chars = &chars[start..end];
        if run_chars.len() > u16::MAX as usize {
            let _ = ScriptFreeCache(&mut cache_ptr);
            return E_OUTOFMEMORY;
        }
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
            let hr = ScriptApplyLogicalWidth(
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
            if hr < 0 {
                let _ = ScriptFreeCache(&mut cache_ptr);
                return hr;
            }
            advances = justified;
        }

        levels.push(sa_mut.s.bidi_level());
        runs.push(AnalyzedRun {
            item: SCRIPT_ITEM {
                i_char_pos: start as i32,
                a: sa_mut,
            },
            char_len: run_chars.len(),
            glyphs,
            log_clust,
            visattr,
            advances,
            goffsets,
            width: abc.advance(),
        });
    }

    if let Some(tabs) = tabs {
        expand_tabs(&tabs, &mut runs, &chars, cache.sfp.wg_blank);
    }
    if dw_flags & SSA_CLIP != 0 && i_req_width >= 0 {
        for run in &mut runs {
            run.update_width();
        }
        clip_runs(&mut runs, i_req_width);
        levels.truncate(runs.len());
        let count = runs.iter().map(|r| r.char_len).sum();
        chars.truncate(count);
        log_attr.truncate(count);
    }
    if dw_flags & SSA_FIT != 0 && i_req_width >= 0 {
        fit_runs(&mut runs, i_req_width);
    }
    let total_w = runs
        .iter_mut()
        .fold(0i32, |w, r| w.saturating_add(r.update_width()));
    let out_chars = chars.len() as i32;
    let mut vis_to_log = vec![0i32; runs.len()];
    if !runs.is_empty() {
        let _ = ScriptLayout(
            runs.len() as i32,
            levels.as_ptr(),
            vis_to_log.as_mut_ptr(),
            std::ptr::null_mut(),
        );
    }

    let obj = Arc::new(ScriptStringAnalysisData {
        hdc,
        flags: dw_flags,
        chars,
        out_chars,
        size: SIZE {
            cx: total_w,
            cy: line_height,
        },
        log_attr,
        runs,
        vis_to_log,
        cache: cache_ptr as usize,
    });
    let handle = register_cache(&mut analyses().lock().unwrap(), &obj);
    pssa.write_unaligned(handle);
    S_OK
}

pub unsafe extern "win64" fn ScriptStringFree(pssa: *mut *mut c_void) -> HRESULT {
    if !gdi32::guest_buffer(pssa, 1, true) {
        return E_INVALIDARG;
    }
    let mut registry = analyses().lock().unwrap();
    let Some(data) = registry.remove(&(pssa.read_unaligned() as usize)) else {
        return E_INVALIDARG;
    };
    pssa.write_unaligned(std::ptr::null_mut());
    drop(registry);
    drop(data);
    S_OK
}

pub unsafe extern "win64" fn ScriptStringValidate(ssa: *mut c_void) -> HRESULT {
    if get_ssa(ssa).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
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
    if !gdi32::guest_buffer(p_x, 1, true) {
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
            p_x.write_unaligned(x_acc.saturating_add(local_x));
            return S_OK;
        }
        x_acc = x_acc.saturating_add(run.width);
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
    if !gdi32::guest_buffer(pi_ch, 1, true) || !gdi32::guest_buffer(pi_trailing, 1, true) {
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
        let run_w = run.width;
        if i_x < x_acc.saturating_add(run_w) {
            let mut local_cp = 0i32;
            let mut local_tr = 0i32;
            let hr = ScriptXtoCP(
                i_x.saturating_sub(x_acc),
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
    if !gdi32::guest_buffer(pi_dx, a.out_chars as usize, true) {
        return E_INVALIDARG;
    }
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
    if a.flags & SSA_GLYPHS == 0 || !gdi32::guest_buffer(pu_order, a.out_chars as usize, true) {
        return E_INVALIDARG;
    }
    let mut vis_pos = 0u32;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        for (k, &glyph) in run.log_clust.iter().enumerate() {
            let ch = run.item.i_char_pos as usize + k;
            pu_order.add(ch).write_unaligned(vis_pos + u32::from(glyph));
        }
        vis_pos += run.glyphs.len() as u32;
    }
    S_OK
}

pub unsafe extern "win64" fn ScriptStringOut(
    ssa: *mut c_void,
    i_x: i32,
    i_y: i32,
    u_options: u32,
    prc: *const RECT,
    i_min_sel: i32,
    i_max_sel: i32,
    f_disabled: BOOL,
) -> HRESULT {
    let Some(a) = get_ssa(ssa) else {
        return E_INVALIDARG;
    };
    if a.hdc == 0
        || a.flags & SSA_GLYPHS == 0
        || u_options & !6 != 0
        || (u_options & 4 != 0 && prc.is_null())
        || (!prc.is_null() && u_options != 0 && !gdi32::guest_buffer(prc, 1, false))
    {
        return E_INVALIDARG;
    }
    // A caller-supplied opaque rectangle covers the whole string once,
    // not once per run where it would erase the preceding output.
    if u_options & 2 != 0
        && !prc.is_null()
        && gdi32::ExtTextOutW(
            a.hdc,
            i_x,
            i_y,
            2,
            prc.cast(),
            std::ptr::null(),
            0,
            std::ptr::null(),
        ) == FALSE
    {
        return E_FAIL;
    }
    let mut x = i_x;
    for &log_idx in &a.vis_to_log {
        let run = &a.runs[log_idx as usize];
        let base = run.item.i_char_pos;
        let first = i_min_sel.saturating_sub(base).clamp(0, run.char_len as i32) as usize;
        let end = i_max_sel.saturating_sub(base).clamp(0, run.char_len as i32) as usize;
        let n = run.glyphs.len();
        // A partial-cluster selection still colors its complete glyph.
        let (lo, hi) = if first < end {
            let a = run.log_clust[first] as usize;
            let b = run.log_clust[end - 1] as usize;
            let next = run
                .log_clust
                .iter()
                .map(|&c| c as usize)
                .filter(|&c| c > a.max(b))
                .min()
                .unwrap_or(n);
            (a.min(b), next)
        } else {
            (0, 0)
        };
        let reverse = run.item.a.f_rtl() && run.item.a.f_logical_order();
        let mut spans = [(0, lo, false), (lo, hi, true), (hi, n, false)];
        if reverse {
            spans.reverse();
        }
        for (mut start, mut stop, selected) in spans {
            if start == stop {
                continue;
            }
            let saved = if selected {
                use crate::user32::misc::GetSysColor;
                let mode = gdi32::SetBkMode(a.hdc, 2);
                let bk = gdi32::SetBkColor(a.hdc, GetSysColor(13));
                let fg = if f_disabled == FALSE {
                    Some(gdi32::SetTextColor(a.hdc, GetSysColor(14)))
                } else {
                    None
                };
                Some((mode, bk, fg))
            } else {
                None
            };
            let mut hr = S_OK;
            while start < stop {
                // ExtTextOutW accepts at most 8192 glyphs on each call.
                let from = if reverse {
                    stop.saturating_sub(8192).max(start)
                } else {
                    start
                };
                let to = if reverse {
                    stop
                } else {
                    (start + 8192).min(stop)
                };
                let mut cache = a.cache as *mut c_void;
                hr = ScriptTextOut(
                    a.hdc,
                    &mut cache,
                    x,
                    i_y,
                    u_options & 4,
                    prc,
                    &run.item.a,
                    std::ptr::null(),
                    0,
                    run.glyphs.as_ptr().add(from),
                    (to - from) as isize,
                    run.advances.as_ptr().add(from),
                    std::ptr::null(),
                    run.goffsets.as_ptr().add(from),
                );
                if hr != S_OK {
                    break;
                }
                for &advance in &run.advances[from..to] {
                    x = x.saturating_add(advance);
                }
                if reverse {
                    stop = from;
                } else {
                    start = to;
                }
            }
            if let Some((mode, bk, fg)) = saved {
                gdi32::SetBkMode(a.hdc, mode);
                gdi32::SetBkColor(a.hdc, bk);
                if let Some(fg) = fg {
                    gdi32::SetTextColor(a.hdc, fg);
                }
            }
            if hr != S_OK {
                return hr;
            }
        }
    }
    S_OK
}

// Wine 12.0-rc2 dlls/gdi32/uniscribe/{usp10,shape}.c, Copyright
// 2005 Steven Edwards for CodeWeavers, 2006 Hans Leidekker, 2010
// CodeWeavers, Aric Stewart. LGPL-2.1-or-later. Preserve the distinction
// between a bad argument, a cache miss and a short result buffer.
unsafe fn checked_analysis(
    psa: *const SCRIPT_ANALYSIS,
) -> Result<Option<SCRIPT_ANALYSIS>, HRESULT> {
    if psa.is_null() {
        return Ok(None);
    }
    if !gdi32::guest_buffer(psa, 1, false) {
        return Err(E_INVALIDARG);
    }
    let analysis = psa.read_unaligned();
    if analysis.script() as usize >= SCRIPT_TABLE.len() {
        return Err(E_INVALIDARG);
    }
    Ok(Some(analysis))
}

unsafe fn font_query<T: Copy>(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    capacity: i32,
    out: *mut T,
    count: *mut i32,
    query: impl FnOnce(&opentype::Layout, Option<SCRIPT_ANALYSIS>) -> Result<Vec<T>, HRESULT>,
) -> HRESULT {
    if capacity <= 0 || !gdi32::guest_buffer(out, 1, true) || !gdi32::guest_buffer(count, 1, true) {
        return E_INVALIDARG;
    }
    let analysis = match checked_analysis(psa) {
        Ok(analysis) => analysis,
        Err(hr) => return hr,
    };
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let values = match cache.layout(hdc).and_then(|layout| query(layout, analysis)) {
        Ok(values) => values,
        Err(hr) => {
            count.write_unaligned(0);
            return hr;
        }
    };
    let n = values.len().min(capacity as usize);
    if !gdi32::guest_buffer(out, n, true) {
        return E_INVALIDARG;
    }
    for (i, value) in values.iter().take(n).enumerate() {
        out.add(i).write_unaligned(*value);
    }
    if n < values.len() {
        count.write_unaligned(0);
        E_OUTOFMEMORY
    } else {
        count.write_unaligned(n as i32);
        S_OK
    }
}

pub unsafe extern "win64" fn ScriptGetFontScriptTags(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    c_max_tags: i32,
    p_script_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    font_query(
        hdc,
        psc,
        psa,
        c_max_tags,
        p_script_tags,
        pc_tags,
        |layout, sa| layout.tags(opentype::Query::Scripts, sa),
    )
}

pub unsafe extern "win64" fn ScriptGetFontLanguageTags(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    tag_script: u32,
    c_max_tags: i32,
    p_lang_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    font_query(
        hdc,
        psc,
        psa,
        c_max_tags,
        p_lang_tags,
        pc_tags,
        |layout, sa| layout.tags(opentype::Query::Languages(tag_script), sa),
    )
}

pub unsafe extern "win64" fn ScriptGetFontFeatureTags(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    tag_script: u32,
    tag_lang_sys: u32,
    c_max_tags: i32,
    p_feature_tags: *mut u32,
    pc_tags: *mut i32,
) -> HRESULT {
    font_query(
        hdc,
        psc,
        psa,
        c_max_tags,
        p_feature_tags,
        pc_tags,
        |layout, sa| layout.tags(opentype::Query::Features(tag_script, tag_lang_sys), sa),
    )
}

pub unsafe extern "win64" fn ScriptGetFontAlternateGlyphs(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    tag_script: u32,
    tag_lang_sys: u32,
    tag_feature: u32,
    w_glyph_id: u16,
    c_max_alternates: i32,
    p_alternates: *mut u16,
    pc_alternates: *mut i32,
) -> HRESULT {
    font_query(
        hdc,
        psc,
        psa,
        c_max_alternates,
        p_alternates,
        pc_alternates,
        |layout, sa| {
            layout.check_script(tag_script, sa)?;
            layout.alternates(tag_script, tag_lang_sys, tag_feature, w_glyph_id)
        },
    )
}

pub unsafe extern "win64" fn ScriptSubstituteSingleGlyph(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    tag_script: u32,
    tag_lang_sys: u32,
    tag_feature: u32,
    l_parameter: i32,
    w_glyph_id: u16,
    pw_out_glyph_id: *mut u16,
) -> HRESULT {
    if l_parameter < 0 || !gdi32::guest_buffer(pw_out_glyph_id, 1, true) {
        return E_INVALIDARG;
    }
    let analysis = match checked_analysis(psa) {
        Ok(sa) => sa,
        Err(hr) => return hr,
    };
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let selected = cache.layout(hdc).and_then(|layout| {
        layout.check_script(tag_script, analysis)?;
        layout.substitution(
            tag_script,
            tag_lang_sys,
            tag_feature,
            w_glyph_id,
            l_parameter as usize,
        )
    });
    match selected {
        Ok(glyph) => {
            pw_out_glyph_id.write_unaligned(glyph);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn ScriptPositionSingleGlyph(
    hdc: usize,
    psc: *mut *mut c_void,
    psa: *const SCRIPT_ANALYSIS,
    tag_script: u32,
    tag_lang_sys: u32,
    tag_feature: u32,
    l_parameter: i32,
    w_glyph_id: u16,
    i_advance: isize,
    g_offset_packed: u64,
    pi_out_advance: *mut i32,
    p_out_goffset: *mut GOFFSET,
) -> HRESULT {
    if !matches!(l_parameter, 0 | 1)
        || !gdi32::guest_buffer(pi_out_advance, 1, true)
        || !gdi32::guest_buffer(p_out_goffset, 1, true)
    {
        return E_INVALIDARG;
    }
    let analysis = match checked_analysis(psa) {
        Ok(sa) => sa,
        Err(hr) => return hr,
    };
    let cache = match ensure_cache(hdc, psc) {
        Ok(cache) => cache,
        Err(hr) => return hr,
    };
    let adjustment = cache.layout(hdc).and_then(|layout| {
        layout.check_script(tag_script, analysis)?;
        layout.position(
            tag_script,
            tag_lang_sys,
            tag_feature,
            w_glyph_id,
            cache.height,
            l_parameter != 0,
        )
    });
    let [x, y, advance] = match adjustment {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    pi_out_advance.write_unaligned((i_advance as i32).saturating_add(advance));
    p_out_goffset.write_unaligned(GOFFSET {
        du: (g_offset_packed as i32).saturating_add(x),
        dv: ((g_offset_packed >> 32) as i32).saturating_add(y),
    });
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wine12_string_clip_trims_visual_output_and_invalidates_stale_handles() {
        unsafe {
            use std::ptr::{null, null_mut};
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(gdi32::SetBkMode(dc, 1), 0);
            let text = [65u16, 66, 67];
            let widths = [10, 13, 15];
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                ScriptStringAnalyse(
                    dc,
                    text.as_ptr().cast(),
                    3,
                    6,
                    -1,
                    SSA_GLYPHS | SSA_CLIP,
                    11,
                    null(),
                    null(),
                    widths.as_ptr(),
                    null(),
                    null(),
                    out
                ),
                S_OK
            );
            let handle = out.read_unaligned();
            assert!(!handle.is_null());
            assert_eq!(ScriptStringValidate(handle), S_OK);
            assert_eq!(*ScriptString_pcOutChars(handle), 1);
            assert_eq!((*ScriptString_pSize(handle)).cx, 10);
            let mut order = [99u32; 3];
            let mut dx = [99; 3];
            assert_eq!(ScriptStringGetOrder(handle, order.as_mut_ptr()), S_OK);
            assert_eq!(ScriptStringGetLogicalWidths(handle, dx.as_mut_ptr()), S_OK);
            assert_eq!(order, [0, 99, 99]);
            assert_eq!(dx, [10, 99, 99]);
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                ScriptStringOut(handle, 20, 10, 0, null(), 0, 0, FALSE),
                S_OK
            );
            let clipped = recorded_glyphs(dc);
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                gdi32::ExtTextOutW(dc, 20, 10, 0, null(), text.as_ptr(), 1, widths.as_ptr()),
                TRUE
            );
            assert_eq!(clipped, recorded_glyphs(dc));
            assert_eq!(ScriptStringFree(out), S_OK);
            assert!(out.read_unaligned().is_null());
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            assert!(ScriptString_pSize(handle).is_null());
            assert_eq!(ScriptStringValidate(handle), E_INVALIDARG);
            let mut stale = handle;
            assert_eq!(ScriptStringFree(&mut stale), E_INVALIDARG);
            assert_eq!(stale, handle);
            assert_eq!(
                ScriptStringValidate(usize::MAX as *mut c_void),
                E_INVALIDARG
            );
            let mut analysis = null_mut();
            assert_eq!(
                ScriptStringAnalyse(
                    0,
                    text.as_ptr().cast(),
                    3,
                    6,
                    -1,
                    SSA_BREAK,
                    0,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    &mut analysis
                ),
                S_OK
            );
            assert_eq!(
                ScriptStringOut(analysis, 0, 0, 0, null(), 0, 0, FALSE),
                E_INVALIDARG
            );
            assert_eq!(ScriptStringFree(&mut analysis), S_OK);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_string_analysis_expands_near_and_far_tabs_and_justifies_spaces() {
        unsafe {
            use std::ptr::{null, null_mut};
            let dc = gdi32::CreateCompatibleDC(0);
            let text = [65u16, 9, 66];
            let widths = [10, 3, 7];
            for (step, expected) in [(32, [10, 18, 7]), (-32, [10, 11, 7])] {
                let tab = SCRIPT_TABDEF {
                    c_tab_stops: 1,
                    i_scale: 4,
                    p_tab_stops: &step,
                    i_tab_origin: 4,
                };
                let mut handle = null_mut();
                assert_eq!(
                    ScriptStringAnalyse(
                        dc,
                        text.as_ptr().cast(),
                        3,
                        6,
                        -1,
                        SSA_GLYPHS | SSA_TAB,
                        0,
                        null(),
                        null(),
                        widths.as_ptr(),
                        &tab,
                        null(),
                        &mut handle
                    ),
                    S_OK
                );
                let mut dx = [0; 3];
                assert_eq!(ScriptStringGetLogicalWidths(handle, dx.as_mut_ptr()), S_OK);
                assert_eq!(dx, expected);
                assert_eq!(
                    (*ScriptString_pSize(handle)).cx,
                    expected.iter().sum::<i32>()
                );
                assert_eq!(ScriptStringFree(&mut handle), S_OK);
            }
            let tab = SCRIPT_TABDEF {
                c_tab_stops: 1,
                i_scale: 4,
                p_tab_stops: null(),
                i_tab_origin: 0,
            };
            let mut handle = null_mut();
            assert_eq!(
                ScriptStringAnalyse(
                    dc,
                    text.as_ptr().cast(),
                    3,
                    6,
                    -1,
                    SSA_GLYPHS | SSA_TAB,
                    0,
                    null(),
                    null(),
                    widths.as_ptr(),
                    &tab,
                    null(),
                    &mut handle
                ),
                E_INVALIDARG
            );
            assert!(handle.is_null());
            for (target, expected) in [(30, [10, 13, 7]), (17, [10, 0, 7]), (8, [5, 0, 3])] {
                assert_eq!(
                    ScriptStringAnalyse(
                        dc,
                        b"A B".as_ptr().cast(),
                        3,
                        6,
                        0,
                        SSA_GLYPHS | SSA_FIT,
                        target,
                        null(),
                        null(),
                        widths.as_ptr(),
                        null(),
                        null(),
                        &mut handle
                    ),
                    S_OK
                );
                let mut dx = [0; 3];
                assert_eq!(ScriptStringGetLogicalWidths(handle, dx.as_mut_ptr()), S_OK);
                assert_eq!(dx, expected);
                assert_eq!((*ScriptString_pSize(handle)).cx, target);
                assert_eq!(ScriptStringFree(&mut handle), S_OK);
            }
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_string_password_repeats_one_input_unit_and_clipping_keeps_whole_clusters() {
        unsafe {
            use std::ptr::{null, null_mut};
            let dc = gdi32::CreateCompatibleDC(0);
            let mut handle = null_mut();
            let mask = 35u16;
            assert_eq!(
                ScriptStringAnalyse(
                    dc,
                    (&mask as *const u16).cast(),
                    4,
                    9,
                    -1,
                    SSA_GLYPHS | SSA_PASSWORD,
                    0,
                    null(),
                    null(),
                    null(),
                    null(),
                    null(),
                    &mut handle
                ),
                S_OK
            );
            let mut width = 0;
            assert_eq!(gdi32::GetCharWidth32W(dc, 35, 35, &mut width), TRUE);
            assert_eq!((*ScriptString_pSize(handle)).cx, 4 * width);
            assert_eq!(get_ssa(handle).unwrap().chars, [mask; 4]);
            assert_eq!(ScriptStringFree(&mut handle), S_OK);
            let pair = [0xd83du16, 0xde00, 65];
            let widths = [7, 7, 10];
            for (limit, chars) in [(8, 0), (14, 2)] {
                assert_eq!(
                    ScriptStringAnalyse(
                        dc,
                        pair.as_ptr().cast(),
                        3,
                        9,
                        -1,
                        SSA_GLYPHS | SSA_CLIP,
                        limit,
                        null(),
                        null(),
                        widths.as_ptr(),
                        null(),
                        null(),
                        &mut handle
                    ),
                    S_OK
                );
                assert_eq!(*ScriptString_pcOutChars(handle), chars);
                assert_eq!((*ScriptString_pSize(handle)).cx, 7 * chars);
                assert_eq!(ScriptStringFree(&mut handle), S_OK);
            }
            let mut rtl = SCRIPT_ANALYSIS::default();
            rtl.set_f_rtl(true);
            rtl.set_script(SCRIPT_ARABIC);
            let (_, log, _) = shape_chars_core(&[0x628, 0x650, 0x62a], &rtl);
            assert_eq!(log, [1, 1, 0]);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_string_selection_colors_only_selected_cells_and_restores_the_dc() {
        unsafe {
            use std::ptr::{null, null_mut};
            let dc = gdi32::CreateCompatibleDC(0);
            let bitmap = gdi32::CreateCompatibleBitmap(dc, 64, 32);
            let old = gdi32::SelectObject(dc, bitmap);
            let background = 0x00253148;
            let foreground = 0x0099bbcc;
            gdi32::SetTextColor(dc, foreground);
            gdi32::SetBkColor(dc, background);
            gdi32::SetBkMode(dc, 1);
            let mut handle = null_mut();
            let cells = [32u16; 3];
            let widths = [12; 3];
            assert_eq!(
                ScriptStringAnalyse(
                    dc,
                    cells.as_ptr().cast(),
                    3,
                    6,
                    -1,
                    SSA_GLYPHS,
                    0,
                    null(),
                    null(),
                    widths.as_ptr(),
                    null(),
                    null(),
                    &mut handle
                ),
                S_OK
            );
            let rect = RECT {
                left: 2,
                top: 2,
                right: 45,
                bottom: 20,
            };
            assert_eq!(
                ScriptStringOut(handle, 4, 4, 4, null(), 1, 2, FALSE),
                E_INVALIDARG
            );
            assert_eq!(ScriptStringOut(handle, 4, 4, 6, &rect, 1, 2, FALSE), S_OK);
            assert_eq!(gdi32::GetPixel(dc, 10, 8), background);
            assert_eq!(
                gdi32::GetPixel(dc, 22, 8),
                crate::user32::misc::GetSysColor(13)
            );
            assert_eq!(gdi32::GetPixel(dc, 34, 8), background);
            assert_eq!(gdi32::GetPixel(dc, 46, 8), 0);
            assert_eq!(gdi32::GetBkMode(dc), 1);
            assert_eq!(gdi32::GetBkColor(dc), background);
            assert_eq!(gdi32::GetTextColor(dc), foreground);
            assert_eq!(ScriptStringFree(&mut handle), S_OK);
            assert_eq!(gdi32::SelectObject(dc, old), bitmap);
            assert_eq!(gdi32::DeleteObject(bitmap), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wine12_place_composes_edge_bearings_and_adjusts_logical_width() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let mut raw = [0u8; 60];
            raw[..4].copy_from_slice(&(-24i32).to_le_bytes());
            raw[28..33].copy_from_slice(b"Arial");
            let font = gdi32::CreateFontIndirectA(raw.as_ptr());
            let previous = gdi32::SelectObject(dc, font);
            let mut cache = std::ptr::null_mut();
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_LATIN);
            let chars = [65u16; 2];
            let mut ids = [0u16; 2];
            assert_eq!(
                gdi32::GetGlyphIndicesW(dc, chars.as_ptr(), 2, ids.as_mut_ptr(), 0),
                2
            );
            let mut single = ABC::default();
            assert_eq!(
                gdi32::GetCharABCWidthsI(dc, 0, 1, ids.as_ptr(), (&mut single as *mut ABC).cast()),
                TRUE
            );
            // The physical A glyph overhangs its cell at this size. Only
            // the outermost bearings belong to the composite AA run.
            assert!(single.abc_a < 0 || single.abc_c < 0);
            let vis = [SCRIPT_VISATTR::new(0, true, false, false); 2];
            let mut widths = [0i32; 2];
            let mut offsets = [GOFFSET::default(); 2];
            let mut bytes = [0xaau8; 14];
            let composite = bytes.as_mut_ptr().add(1).cast::<ABC>();
            for indexed in [true, false] {
                sa.set_f_no_glyph_index(!indexed);
                let input = if indexed { ids } else { chars };
                assert_eq!(
                    ScriptPlace(
                        dc,
                        &mut cache,
                        input.as_ptr(),
                        2,
                        vis.as_ptr(),
                        &mut sa,
                        widths.as_mut_ptr(),
                        offsets.as_mut_ptr(),
                        composite
                    ),
                    S_OK
                );
                assert_eq!(widths, [single.advance(); 2]);
                let abc = composite.read_unaligned();
                assert_eq!(abc.abc_a, single.abc_a);
                assert_eq!(abc.abc_c, single.abc_c);
                assert_eq!(abc.abc_b, single.abc_b + single.advance() as u32);
                assert_eq!(abc.advance(), widths.iter().sum::<i32>());
            }
            let custom = [30i32, 31];
            let log = [0u16, 1];
            assert_eq!(
                ScriptApplyLogicalWidth(
                    custom.as_ptr(),
                    2,
                    2,
                    log.as_ptr(),
                    vis.as_ptr(),
                    widths.as_ptr(),
                    &sa,
                    composite,
                    widths.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(widths, custom);
            let abc = composite.read_unaligned();
            assert_eq!(abc.advance(), 61);
            assert_eq!((abc.abc_a, abc.abc_c), (single.abc_a, single.abc_c));
            let invalid = [0u16, 2];
            assert_eq!(
                ScriptApplyLogicalWidth(
                    custom.as_ptr(),
                    2,
                    2,
                    invalid.as_ptr(),
                    vis.as_ptr(),
                    widths.as_ptr(),
                    &sa,
                    composite,
                    widths.as_mut_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(widths, custom);
            assert_eq!(composite.read_unaligned(), abc);
            assert_eq!((bytes[0], bytes[13]), (0xaa, 0xaa));
            assert_eq!(ScriptFreeCache(&mut cache), S_OK);
            assert_eq!(gdi32::SelectObject(dc, previous), font);
            assert_eq!(gdi32::DeleteObject(font), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_cmap_and_abc_cache_store_physical_indices_and_report_misses() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let mut cache = std::ptr::null_mut();
            let mut glyph_buffer = [0xccu8; 6];
            let glyphs = glyph_buffer.as_mut_ptr().add(1).cast::<u16>();
            let text = [0x41u16, 0x56];
            let mut expected = [0; 2];
            assert_eq!(
                gdi32::GetGlyphIndicesW(dc, text.as_ptr(), 2, expected.as_mut_ptr(), 0),
                2
            );
            assert_eq!(
                ScriptGetCMap(dc, &mut cache, text.as_ptr(), 2, 0, glyphs),
                S_OK
            );
            assert_eq!(glyphs.cast::<[u16; 2]>().read_unaligned(), expected);
            assert_eq!((glyph_buffer[0], glyph_buffer[5]), (0xcc, 0xcc));
            assert_eq!(
                ScriptGetCMap(0, &mut cache, &0x51u16, 1, 0, glyphs),
                E_PENDING
            );
            assert_eq!(
                ScriptGetCMap(dc, &mut cache, &u16::MAX, 1, 0, glyphs),
                S_FALSE
            );
            assert_eq!(glyphs.read_unaligned(), 0);
            let mut abc = ABC::default();
            let mut direct = ABC::default();
            assert_eq!(
                ScriptGetGlyphABCWidth(0, &mut cache, expected[0], &mut abc),
                E_PENDING
            );
            assert_eq!(
                ScriptGetGlyphABCWidth(dc, &mut cache, expected[0], &mut abc),
                S_OK
            );
            assert_eq!(
                gdi32::GetCharABCWidthsI(
                    dc,
                    0,
                    1,
                    expected.as_ptr(),
                    (&mut direct as *mut ABC).cast()
                ),
                TRUE
            );
            assert_eq!(abc, direct);
            assert!(abc.advance() > 0);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            abc = ABC::default();
            assert_eq!(
                ScriptGetGlyphABCWidth(0, &mut cache, expected[0], &mut abc),
                S_OK
            );
            assert_eq!(abc, direct);
            assert_eq!(
                ScriptGetCMap(0, &mut cache, text.as_ptr(), 2, 0, glyphs),
                S_OK
            );
            assert_eq!(glyphs.cast::<[u16; 2]>().read_unaligned(), expected);
            assert_eq!(ScriptFreeCache(&mut cache), S_OK);
        }
    }

    unsafe fn recorded_glyphs(dc: usize) -> (Vec<gdi32::POINT>, Vec<u8>) {
        assert_eq!(gdi32::EndPath(dc), TRUE);
        let n = gdi32::GetPath(dc, std::ptr::null_mut(), std::ptr::null_mut(), 0);
        assert!(n > 0);
        let mut points = vec![gdi32::POINT::default(); n as usize];
        let mut types = vec![0; n as usize];
        assert_eq!(
            gdi32::GetPath(dc, points.as_mut_ptr(), types.as_mut_ptr(), n),
            n
        );
        (points, types)
    }

    #[test]
    fn wine12_logical_widths_follow_visual_cluster_starts_and_preserve_negative_sums() {
        unsafe {
            let base = SCRIPT_VISATTR::new(0, true, false, false);
            let mark = SCRIPT_VISATTR::new(0, false, true, true);
            let sa = SCRIPT_ANALYSIS::default();
            let map = [0u16, 1, 2];
            // The visual cluster boundaries and the character map need
            // not coincide. Exercise the overlapping suffixes covered by
            // Wine's usp10/tests/usp10.c test_ScriptGetLogicalWidths.
            for (vis, expected) in [
                ([base, base, base], [5, 11, 16]),
                ([mark, mark, mark], [32, 27, 16]),
                ([base, base, mark], [5, 27, 16]),
                ([mark, base, mark], [5, 27, 16]),
            ] {
                let mut data = [0xeeu8; 14];
                let p = data.as_mut_ptr().add(1).cast::<i32>();
                p.cast::<[i32; 3]>().write_unaligned([5, 11, 16]);
                assert_eq!(
                    ScriptGetLogicalWidths(&sa, 3, 3, p, map.as_ptr(), vis.as_ptr(), p),
                    S_OK
                );
                assert_eq!(p.cast::<[i32; 3]>().read_unaligned(), expected);
                assert_eq!((data[0], data[13]), (0xee, 0xee));
            }
            let map = [0u16, 0, 2];
            let vis = [base, mark, base];
            let advances = [2, -7, 4];
            let mut widths = [0; 3];
            assert_eq!(
                ScriptGetLogicalWidths(
                    &sa,
                    3,
                    3,
                    advances.as_ptr(),
                    map.as_ptr(),
                    vis.as_ptr(),
                    widths.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(widths, [-3, -2, 4]);
            assert_eq!(
                ScriptApplyLogicalWidth(
                    widths.as_ptr(),
                    3,
                    3,
                    map.as_ptr(),
                    vis.as_ptr(),
                    advances.as_ptr(),
                    &sa,
                    std::ptr::null_mut(),
                    widths.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(widths, advances);
            let invalid = [0u16, 2, 1];
            assert_eq!(
                ScriptGetLogicalWidths(
                    &sa,
                    3,
                    3,
                    advances.as_ptr(),
                    invalid.as_ptr(),
                    vis.as_ptr(),
                    widths.as_mut_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(widths, advances);
            let overflow = [i32::MAX, 1, 2];
            assert_eq!(
                ScriptGetLogicalWidths(
                    &sa,
                    3,
                    3,
                    overflow.as_ptr(),
                    [0u16, 2, 2].as_ptr(),
                    vis.as_ptr(),
                    widths.as_mut_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(widths, advances);
        }
    }

    #[test]
    fn wine12_caret_edges_snap_thai_and_interpolate_arabic_across_large_advances() {
        unsafe {
            let mut sa = SCRIPT_ANALYSIS::default();
            let map = [0u16; 3];
            let vis = SCRIPT_VISATTR::new(0, true, false, false);
            let width = i32::MAX;
            for rtl in [false, true] {
                sa.set_f_rtl(rtl);
                for script in [SCRIPT_THAI, SCRIPT_ARABIC, SCRIPT_HEBREW] {
                    sa.set_script(script);
                    let snap = script == SCRIPT_THAI;
                    let mut x = -1;
                    let mut cp = -1;
                    let mut tr = -1;
                    assert_eq!(
                        ScriptCPtoX(1, TRUE, 3, 1, map.as_ptr(), &vis, &width, &sa, &mut x),
                        S_OK
                    );
                    let distance = if snap { width } else { 1_431_655_764 };
                    assert_eq!(x, if rtl { width - distance } else { distance });
                    let near_end = if rtl { 0 } else { width - 1 };
                    assert_eq!(
                        ScriptXtoCP(
                            near_end,
                            3,
                            1,
                            map.as_ptr(),
                            &vis,
                            &width,
                            &sa,
                            &mut cp,
                            &mut tr
                        ),
                        S_OK
                    );
                    assert_eq!((cp, tr), if snap { (0, 3) } else { (2, 1) });
                }
            }
        }
    }

    #[test]
    fn wine12_justify_prefers_connecting_glyphs_and_respects_kashida_minimum() {
        unsafe {
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_ARABIC);
            let (_, _, vis) = shape_chars_core(&[0x633, 0x640, 0x628, 32, 0x628, 0x627], &sa);
            assert_eq!(
                vis.iter().map(|v| v.justification()).collect::<Vec<_>>(),
                [
                    SCRIPT_JUSTIFY_ARABIC_SEEN,
                    SCRIPT_JUSTIFY_ARABIC_KASHIDA,
                    SCRIPT_JUSTIFY_ARABIC_BA,
                    SCRIPT_JUSTIFY_ARABIC_BLANK,
                    SCRIPT_JUSTIFY_NONE,
                    SCRIPT_JUSTIFY_ARABIC_ALEF,
                ]
            );
            let mut widths = [10i32; 6];
            assert_eq!(
                ScriptJustify(vis.as_ptr(), widths.as_ptr(), 6, 15, 7, widths.as_mut_ptr()),
                S_OK
            );
            assert_eq!(widths, [25, 10, 10, 10, 10, 10]);
            assert_eq!(
                ScriptJustify(vis.as_ptr(), widths.as_ptr(), 6, 5, 7, widths.as_mut_ptr()),
                S_OK
            );
            assert_eq!(widths, [25, 10, 10, 15, 10, 10]);
            let blanks = [SCRIPT_VISATTR::new(SCRIPT_JUSTIFY_BLANK, true, false, false); 2];
            let thin = [1, 10];
            assert_eq!(
                ScriptJustify(
                    blanks.as_ptr(),
                    thin.as_ptr(),
                    2,
                    -7,
                    0,
                    widths.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(&widths[..2], &[0, 4]);
            assert_eq!(
                ScriptJustify(
                    blanks.as_ptr(),
                    thin.as_ptr(),
                    2,
                    i32::MIN,
                    0,
                    widths.as_mut_ptr()
                ),
                S_FALSE
            );
            assert_eq!(&widths[..2], &thin);
            let none = [SCRIPT_VISATTR::default(); 2];
            assert_eq!(
                ScriptJustify(none.as_ptr(), thin.as_ptr(), 2, 5, 0, widths.as_mut_ptr()),
                S_FALSE
            );
            assert_eq!(&widths[..2], &thin);
            let capped = [i32::MAX - 3, 8];
            let rtl = [vis[0], vis[3]];
            assert_eq!(
                ScriptJustify(rtl.as_ptr(), capped.as_ptr(), 2, 8, 7, widths.as_mut_ptr()),
                S_OK
            );
            assert_eq!(&widths[..2], &[i32::MAX - 3, 16]);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wine12_kashida_output_uses_real_extenders_and_exact_extra_width() {
        unsafe {
            use std::ptr::{null, null_mut};
            let dc = gdi32::CreateCompatibleDC(0);
            let mut raw = [0u8; 60];
            raw[..4].copy_from_slice(&(-40i32).to_le_bytes());
            raw[28..37].copy_from_slice(b"Geeza Pro");
            let font = gdi32::CreateFontIndirectA(raw.as_ptr());
            let previous = gdi32::SelectObject(dc, font);
            gdi32::SetTextAlign(dc, 24);
            gdi32::SetBkMode(dc, 1);
            let mut cache = null_mut();
            let mut props = SCRIPT_FONTPROPERTIES {
                c_bytes: 16,
                ..Default::default()
            };
            assert_eq!(ScriptGetFontProperties(dc, &mut cache, &mut props), S_OK);
            let k = props.wg_kashida;
            let width = props.i_kashida_width;
            assert!(k != 0 && width > 2);
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_ARABIC);
            sa.set_f_rtl(true);
            let mut measured = 0;
            assert_eq!(gdi32::GetCharWidthI(dc, 0, 1, &k, &mut measured), TRUE);
            assert_eq!(measured, width);
            let justified = width * 2 + 2;
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                ScriptTextOut(
                    dc,
                    &mut cache,
                    7,
                    50,
                    0,
                    null(),
                    &sa,
                    null(),
                    0,
                    &k,
                    1,
                    &width,
                    &justified,
                    null()
                ),
                S_OK
            );
            let generated = recorded_glyphs(dc);
            // One original glyph, then two extenders overlapping for
            // a requested gap that is two pixels wider than a kashida.
            let expected = [k, k, k];
            let advances = [width, 0, 2, 0, width, 0];
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                gdi32::ExtTextOutW(
                    dc,
                    7,
                    50,
                    0x3010,
                    null(),
                    expected.as_ptr(),
                    3,
                    advances.as_ptr()
                ),
                TRUE
            );
            assert_eq!(generated, recorded_glyphs(dc));
            assert_eq!(
                ScriptTextOut(
                    dc,
                    &mut cache,
                    7,
                    50,
                    0,
                    null(),
                    &sa,
                    null(),
                    0,
                    &k,
                    1,
                    &width,
                    &i32::MAX,
                    null()
                ),
                E_OUTOFMEMORY
            );
            assert_eq!(ScriptFreeCache(&mut cache), S_OK);
            assert_eq!(gdi32::SelectObject(dc, previous), font);
            assert_eq!(gdi32::DeleteObject(font), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_script_text_out_applies_glyphs_justified_widths_and_offsets() {
        unsafe {
            use std::ptr::null;
            let dc = gdi32::CreateCompatibleDC(0);
            let mut cache = std::ptr::null_mut();
            assert_eq!(gdi32::SetBkMode(dc, 1), 2);
            assert_eq!(gdi32::SetTextAlign(dc, 24), 0);
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_LATIN);
            let text = [0x41u16, 0x4f];
            let mut glyphs = [0; 2];
            let mut expected = [0; 2];
            let mut clusters = [0; 2];
            let mut vis = [SCRIPT_VISATTR::default(); 2];
            let mut n = 0;
            let mut advance = [0; 2];
            let mut offsets = [GOFFSET::default(); 2];
            let mut abc = ABC::default();
            assert_eq!(
                ScriptShape(
                    dc,
                    &mut cache,
                    text.as_ptr(),
                    2,
                    2,
                    &mut sa,
                    glyphs.as_mut_ptr(),
                    clusters.as_mut_ptr(),
                    vis.as_mut_ptr(),
                    &mut n
                ),
                S_OK
            );
            assert_eq!(n, 2);
            assert_eq!(
                gdi32::GetGlyphIndicesW(dc, text.as_ptr(), 2, expected.as_mut_ptr(), 0),
                2
            );
            assert_eq!(glyphs, expected);
            assert!(!sa.f_no_glyph_index());
            assert_eq!(
                ScriptPlace(
                    dc,
                    &mut cache,
                    glyphs.as_ptr(),
                    2,
                    vis.as_ptr(),
                    &mut sa,
                    advance.as_mut_ptr(),
                    offsets.as_mut_ptr(),
                    &mut abc
                ),
                S_OK
            );
            assert_eq!(abc.advance(), advance[0] + advance[1]);
            for i in 0..2 {
                let mut individual = ABC::default();
                assert_eq!(
                    ScriptGetGlyphABCWidth(0, &mut cache, glyphs[i], &mut individual),
                    S_OK
                );
                assert_eq!(individual.advance(), advance[i]);
            }
            offsets = [GOFFSET { du: 2, dv: -3 }, GOFFSET { du: -1, dv: 4 }];
            let justified = [19i32, 21];
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                ScriptTextOut(
                    dc,
                    &mut cache,
                    10,
                    50,
                    0,
                    null(),
                    &sa,
                    null(),
                    0,
                    glyphs.as_ptr(),
                    2,
                    advance.as_ptr(),
                    justified.as_ptr(),
                    offsets.as_ptr()
                ),
                S_OK
            );
            let run = recorded_glyphs(dc);
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            let steps = [16i32, 7, 22, -4];
            assert_eq!(
                gdi32::ExtTextOutW(
                    dc,
                    12,
                    47,
                    0x2010,
                    null(),
                    expected.as_ptr(),
                    2,
                    steps.as_ptr()
                ),
                TRUE
            );
            assert_eq!(recorded_glyphs(dc), run);

            sa.set_f_no_glyph_index(true);
            assert_eq!(
                ScriptShape(
                    dc,
                    &mut cache,
                    text.as_ptr(),
                    2,
                    2,
                    &mut sa,
                    glyphs.as_mut_ptr(),
                    clusters.as_mut_ptr(),
                    vis.as_mut_ptr(),
                    &mut n
                ),
                S_OK
            );
            assert_eq!(glyphs, text);
            assert_eq!(gdi32::BeginPath(dc), TRUE);
            assert_eq!(
                ScriptTextOut(
                    dc,
                    &mut cache,
                    10,
                    50,
                    0,
                    null(),
                    &sa,
                    null(),
                    0,
                    glyphs.as_ptr(),
                    2,
                    advance.as_ptr(),
                    justified.as_ptr(),
                    offsets.as_ptr()
                ),
                S_OK
            );
            assert_eq!(recorded_glyphs(dc), run);
            assert_eq!(ScriptFreeCache(&mut cache), S_OK);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_shape_joins_arabic_with_font_coverage_and_keeps_surrogates_together() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let mut lf = [0u8; 92];
            lf[..4].copy_from_slice(&(-24i32).to_le_bytes());
            for (i, ch) in "Arial".encode_utf16().enumerate() {
                lf[28 + i * 2..30 + i * 2].copy_from_slice(&ch.to_le_bytes());
            }
            let font = gdi32::CreateFontIndirectW(lf.as_ptr());
            let old = gdi32::SelectObject(dc, font);
            let mut cache = std::ptr::null_mut();
            let mut sa = SCRIPT_ANALYSIS::default();
            sa.set_script(SCRIPT_ARABIC);
            sa.set_f_rtl(true);
            let mut glyphs = [0; 4];
            let mut clust = [0; 4];
            let mut vis = [SCRIPT_VISATTR::default(); 4];
            let mut n = 0;
            let mut expected = [0; 3];
            let text = [0x633u16, 0x644, 0x645];
            let forms = [0xfee2u16, 0xfee0, 0xfeb3];
            assert_eq!(
                gdi32::GetGlyphIndicesW(dc, forms.as_ptr(), 3, expected.as_mut_ptr(), 0),
                3
            );
            assert!(expected.iter().all(|&g| g != 0));
            assert_eq!(
                ScriptShape(
                    dc,
                    &mut cache,
                    text.as_ptr(),
                    3,
                    4,
                    &mut sa,
                    glyphs.as_mut_ptr(),
                    clust.as_mut_ptr(),
                    vis.as_mut_ptr(),
                    &mut n
                ),
                S_OK
            );
            assert_eq!(&glyphs[..3], &expected);
            assert_eq!(&clust[..3], &[2, 1, 0]);
            sa.set_script(SCRIPT_LATIN);
            let text = [0x41u16, 0xd83c, 0xdf0d, 0x42];
            for rtl in [false, true] {
                sa.set_f_rtl(rtl);
                assert_eq!(
                    ScriptShape(
                        dc,
                        &mut cache,
                        text.as_ptr(),
                        4,
                        3,
                        &mut sa,
                        glyphs.as_mut_ptr(),
                        clust.as_mut_ptr(),
                        vis.as_mut_ptr(),
                        &mut n
                    ),
                    S_OK
                );
                assert_eq!(n, 3);
                assert_eq!(clust, if rtl { [2, 1, 1, 0] } else { [0, 1, 1, 2] });
                let marked = [0x41u16, 0xd83c, 0xdf0d, 0x0301];
                assert_eq!(
                    ScriptShape(
                        dc,
                        &mut cache,
                        marked.as_ptr(),
                        4,
                        3,
                        &mut sa,
                        glyphs.as_mut_ptr(),
                        clust.as_mut_ptr(),
                        vis.as_mut_ptr(),
                        &mut n
                    ),
                    S_OK
                );
                assert_eq!(n, 3);
                assert_eq!(clust, if rtl { [2, 0, 0, 0] } else { [0, 1, 1, 1] });
            }
            assert_eq!(ScriptFreeCache(&mut cache), S_OK);
            assert_eq!(gdi32::SelectObject(dc, old), font);
            assert_eq!(gdi32::DeleteObject(font), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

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
            assert_eq!(abc.advance(), sum_adv);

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
            let forms = [0xFEE2, 0xFEE0, 0xFEB3];
            // Verify the contextual forms themselves, even when the stock
            // font lacks one or more of the corresponding Arabic glyphs.
            assert_eq!(shape_chars_core(&arabic, &sa_ar).0, forms);
            let mut expected = [0; 3];
            assert_eq!(gdi32::GetGlyphIndicesW(hdc, forms.as_ptr(), 3, expected.as_mut_ptr(), 0), 3);
            assert_eq!(&ar_g[..3], &expected);
            assert_eq!(&ar_lc[..3], &[2, 1, 0]);

            // Font properties, height, and logical widths.
            let mut sfp = SCRIPT_FONTPROPERTIES {
                c_bytes: std::mem::size_of::<SCRIPT_FONTPROPERTIES>() as i32,
                ..Default::default()
            };
            assert_eq!(ScriptGetFontProperties(0, &mut sc, &mut sfp), S_OK);
            let mut space = 0u16;
            assert_eq!(gdi32::GetGlyphIndicesW(hdc, &0x20u16, 1, &mut space, 1), 1);
            assert_ne!(space, u16::MAX);
            assert_eq!(sfp.wg_blank, space);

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
            let mirrored: Vec<u16> = ")a(]b[".encode_utf16().collect();
            let mut expected = [0u16; 6];
            assert_eq!(gdi32::GetGlyphIndicesW(hdc, mirrored.as_ptr(), 6, expected.as_mut_ptr(), 1), 6);
            assert!(expected.iter().all(|&g| g != 0 && g != u16::MAX));
            assert_ne!(expected[0], expected[2]);
            assert_ne!(expected[3], expected[5]);
            assert_eq!(mapped, expected);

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
                assert_eq!(abc.advance(), adv.iter().sum::<i32>());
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
                assert_eq!(abc.advance(), adv.iter().sum::<i32>());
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
