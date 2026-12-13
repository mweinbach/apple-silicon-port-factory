// Wine 12.0-rc2 dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later)
// and include/icu.h (Copyright © 2016-2025 Unicode, Inc., Unicode-3.0).
// Argument classification and parsing adapted from libs/icui18n/{umsg,
// msgfmt,choicfmt}.cpp and libs/icucommon/messagepattern.cpp, © 1997-2015 IBM
// Corporation and others, © 2016 and later Unicode, Inc. and others.
// The upstream implementation license is Unicode-DFS-2016, reproduced in
// third_party/wine-12/libs/icucommon/LICENSE.
//
// Windows uses an eight-byte slot per argument. A host va_list must point
// only at validated, host-owned arguments and aligned copies of UChar strings.
// ICU parses numeric outputs into a runtime-selected Formattable type, not
// necessarily the type used for input. Stage its exact width before writing
// to the caller. Never let a native parser write through guest pointers.

use super::*;
use crate::va::win64_varargs_thunk;
use std::ptr::{null, null_mut};

type View = *const c_void;
type Handle = *mut c_void;
type Status = *mut i32;
type MsgResult<T> = Result<T, i32>;
const U_MESSAGE_PARSE_ERROR: i32 = 6;
const U_ARGUMENT_TYPE_MISMATCH: i32 = 0x1010c;
const MAX_INDEX: usize = 0x7fff; // ICU MessagePattern::Part::MAX_VALUE
const MAX_UNITS: usize = dates::MAX_UNITS as usize;

macro_rules! native {
    ($name:literal, ($($arg:ty),* $(,)?) $(-> $out:ty)?) => {
        icu_sym!($name, unsafe extern "C" fn($($arg),*) $(-> $out)?)
            .ok_or(U_UNSUPPORTED_ERROR)?
    };
}

struct NativeObject(Handle, unsafe extern "C" fn(Handle));

impl NativeObject {
    unsafe fn new(
        handle: Handle,
        close: unsafe extern "C" fn(Handle),
        err: i32,
    ) -> MsgResult<Self> {
        Ok(Self(dates::opened(handle, err, close)?, close))
    }
}

impl Drop for NativeObject {
    fn drop(&mut self) {
        unsafe {
            (self.1)(self.0);
        }
    }
}

// Host-only pattern and field text. Leave room for the terminator on a
// second extraction when the first buffer was too small or exactly full.
unsafe fn collect_text(mut get: impl FnMut(*mut u16, i32, Status) -> i32) -> MsgResult<Vec<u16>> {
    let mut text = vec![0u16; 128];
    for _ in 0..2 {
        let mut err = 0;
        let n = get(text.as_mut_ptr(), text.len() as i32, &mut err);
        if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
            return Err(err);
        }
        if n < 0 || n as usize > MAX_UNITS {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        let n = n as usize;
        if n < text.len() && !u_failure(err) {
            text.truncate(n);
            return Ok(text);
        }
        if n < text.len() {
            return Err(err);
        }
        text.try_reserve_exact(n + 1 - text.len())
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        text.resize(n + 1, 0);
    }
    Err(U_INTERNAL_PROGRAM_ERROR)
}

unsafe fn guest_text(ptr: *const u16, length: i32) -> MsgResult<Vec<u16>> {
    require(!ptr.is_null())?;
    if length > dates::MAX_UNITS {
        return Err(U_INDEX_OUTOFBOUNDS_ERROR);
    }
    let mut units = dates::input(ptr, length)?;
    units.pop(); // Message patterns and parse sources use an explicit length.
    Ok(units)
}

unsafe fn open(
    pattern: &[u16],
    locale: *const c_char,
    parse_error: *mut UParseError,
    err: &mut i32,
) -> MsgResult<NativeObject> {
    let create =
        native!("umsg_open", (*const u16, i32, *const c_char, *mut UParseError, Status) -> Handle);
    let close = native!("umsg_close", (Handle));
    let fmt = numbers::with_parse_error(parse_error, |parse| {
        let empty = 0u16;
        let ptr = if pattern.is_empty() {
            &empty
        } else {
            pattern.as_ptr()
        };
        create(ptr, pattern.len() as i32, locale, parse, err)
    })?;
    // A syntax error or conflicting argument types can still return an
    // allocated formatter, which must be closed even on that failure path.
    NativeObject::new(fmt, close, *err)
}

// ICU Pattern_White_Space, used for argument identifiers and keywords.
fn pattern_space(c: u16) -> bool {
    matches!(c, 9..=13 | 32 | 0x85 | 0x200e..=0x200f | 0x2028..=0x2029)
}

fn trim(mut s: &[u16]) -> &[u16] {
    while s.first().is_some_and(|&c| pattern_space(c)) {
        s = &s[1..];
    }
    while s.last().is_some_and(|&c| pattern_space(c)) {
        s = &s[..s.len() - 1];
    }
    s
}

fn keyword(input: &[u16], key: &[u8]) -> bool {
    let input = trim(input);
    input.len() == key.len()
        && input
            .iter()
            .zip(key)
            .all(|(&c, &k)| c <= 0x7f && (c as u8).eq_ignore_ascii_case(&k))
}

const QUOTE: u16 = b'\'' as u16;
const OPEN: u16 = b'{' as u16;
const CLOSE: u16 = b'}' as u16;
const COMMA: u16 = b',' as u16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arg {
    Unused,
    String,
    Integer,
    Double,
    Date,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    String,
    Number,
    Date,
    Time,
    Spellout,
    Ordinal,
    Duration,
    Choice,
    Plural,
    Select,
}

impl Field {
    fn from_name(name: &[u16]) -> MsgResult<Self> {
        for (name_bytes, kind) in [
            (b"number".as_slice(), Self::Number),
            (b"date", Self::Date),
            (b"time", Self::Time),
            (b"spellout", Self::Spellout),
            (b"ordinal", Self::Ordinal),
            (b"duration", Self::Duration),
            (b"choice", Self::Choice),
            (b"plural", Self::Plural),
            (b"selectordinal", Self::Plural),
            (b"select", Self::Select),
        ] {
            if keyword(name, name_bytes) {
                return Ok(kind);
            }
        }
        Err(U_UNSUPPORTED_ERROR)
    }

    fn argument(self, style: &[u16]) -> Arg {
        match self {
            Field::String | Field::Select => Arg::String,
            Field::Number if keyword(style, b"integer") => Arg::Integer,
            Field::Date | Field::Time => Arg::Date,
            _ => Arg::Double,
        }
    }
}

struct Placeholder<'p> {
    index: usize,
    field: Field,
    style: &'p [u16],
    range: std::ops::Range<usize>,
    top_level: bool,
}

struct Plan<'p> {
    pattern: &'p [u16],
    has_names: bool,
    has_dates: bool,
    slots: Vec<Arg>,
    fields: Vec<Placeholder<'p>>,
}

// After native syntax validation, classify numbered argument slots across
// every plural, select and choice branch. Each repeated argument must have
// one type. ICU's C wrapper consumes no slots for names, even when names
// and numbers are mixed. Still visit all numbered arguments inside them.
impl<'p> Plan<'p> {
    fn new(pattern: &'p [u16]) -> MsgResult<Self> {
        let mut plan = Self {
            pattern,
            has_names: false,
            has_dates: false,
            slots: Vec::new(),
            fields: Vec::new(),
        };
        plan.message(0, None, 0)?;
        Ok(plan)
    }

    fn message(&mut self, mut i: usize, parent: Option<Field>, depth: usize) -> MsgResult<usize> {
        if depth > 32 {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let text = self.pattern;
        while let Some(&c) = text.get(i) {
            match c {
                QUOTE => i = quoted(text, i, parent, |_| {}),
                OPEN => i = self.placeholder(i, depth)?,
                CLOSE if parent.is_some() => return Ok(i + 1),
                _ => i += 1,
            }
        }
        if parent.is_some() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        Ok(i)
    }

    fn placeholder(&mut self, start: usize, depth: usize) -> MsgResult<usize> {
        let text = self.pattern;
        let mut i = start + 1;
        let first = i;
        while text.get(i).is_some_and(|&c| c != COMMA && c != CLOSE) {
            i += 1;
        }
        let name = trim(&text[first..i]);
        if name.is_empty() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let field = if text.get(i) == Some(&COMMA) {
            i += 1;
            let begin = i;
            while text.get(i).is_some_and(|&c| c != COMMA && c != CLOSE) {
                i += 1;
            }
            Field::from_name(&text[begin..i])?
        } else {
            Field::String
        };
        let mut style = &text[0..0];
        let end = match text.get(i).copied() {
            Some(CLOSE) => i + 1,
            Some(COMMA) => {
                let begin = i + 1;
                let end = match field {
                    Field::Choice => self.message(begin, Some(field), depth + 1)?,
                    Field::Plural | Field::Select => self.branches(begin, field, depth + 1)?,
                    _ => style_end(text, begin)?,
                };
                style = &text[begin..end - 1];
                end
            }
            _ => return Err(U_UNSUPPORTED_ERROR),
        };
        let arg = field.argument(style);
        self.has_dates |= arg == Arg::Date;
        // MessagePattern::parseArgNumber defers numeric errors until it
        // knows the *whole* identifier consists of ASCII digits.
        if !name.iter().all(|c| (48..=57).contains(c)) {
            self.has_names = true;
            return Ok(end);
        }
        if name.len() > 1 && name[0] == 48 {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let mut index = 0usize;
        for &c in name {
            index = index * 10 + (c - 48) as usize;
            if index > MAX_INDEX {
                return Err(U_INDEX_OUTOFBOUNDS_ERROR);
            }
        }
        if index >= self.slots.len() {
            self.slots.resize(index + 1, Arg::Unused);
        }
        if self.slots[index] != Arg::Unused && self.slots[index] != arg {
            return Err(U_ARGUMENT_TYPE_MISMATCH);
        }
        self.slots[index] = arg;
        self.fields
            .try_reserve(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        self.fields.push(Placeholder {
            index,
            field,
            style,
            range: start..end,
            top_level: depth == 0,
        });
        Ok(end)
    }

    fn branches(&mut self, mut i: usize, parent: Field, depth: usize) -> MsgResult<usize> {
        while let Some(&c) = self.pattern.get(i) {
            match c {
                OPEN => i = self.message(i + 1, Some(parent), depth)?,
                CLOSE => return Ok(i + 1),
                QUOTE => return Err(U_UNSUPPORTED_ERROR),
                _ => i += 1,
            }
        }
        Err(U_UNSUPPORTED_ERROR)
    }
}

fn style_end(text: &[u16], mut i: usize) -> MsgResult<usize> {
    // Simple styles use required apostrophe quoting. Braces may also be
    // nested as part of a number or date pattern, without adding arguments.
    let mut depth = 0;
    while let Some(&c) = text.get(i) {
        i += 1;
        match c {
            QUOTE => {
                while text.get(i).is_some_and(|&u| u != QUOTE) {
                    i += 1;
                }
                if i == text.len() {
                    return Err(U_UNSUPPORTED_ERROR);
                }
                i += 1;
            }
            OPEN => depth += 1,
            CLOSE if depth == 0 => return Ok(i),
            CLOSE => depth -= 1,
            _ => {}
        }
    }
    Err(U_UNSUPPORTED_ERROR)
}

// MessagePattern uses DOUBLE_OPTIONAL: an ordinary apostrophe in a word is
// literal. Quoting starts before message syntax or a context-specific # or |.
fn quoted(text: &[u16], start: usize, parent: Option<Field>, mut skip: impl FnMut(usize)) -> usize {
    let next = text.get(start + 1).copied();
    if next == Some(QUOTE) {
        skip(start + 1);
        return start + 2;
    }
    let quoted = matches!(next, Some(OPEN | CLOSE))
        || (parent == Some(Field::Plural) && next == Some(b'#' as u16))
        || (parent == Some(Field::Choice) && next == Some(b'|' as u16));
    if !quoted {
        return start + 1;
    }
    skip(start);
    let mut i = start + 1;
    while let Some(&c) = text.get(i) {
        i += 1;
        if c == QUOTE {
            if text.get(i) != Some(&QUOTE) {
                skip(i - 1);
                break;
            }
            skip(i);
            i += 1;
        }
    }
    i
}

fn literal(text: &[u16]) -> Vec<u16> {
    let mut result = Vec::with_capacity(text.len());
    let mut start = 0;
    let mut i = 0;
    while i < text.len() {
        if text[i] == QUOTE {
            i = quoted(text, i, None, |at| {
                result.extend_from_slice(&text[start..at]);
                start = at + 1;
            });
        } else {
            i += 1;
        }
    }
    result.extend_from_slice(&text[start..]);
    result
}

// A thunk's fallback array on arm64 holds 12 slots. When the JIT supplied
// its real stack window, use that window instead. A v-entry receives the
// caller's explicit Win64 list and relies on guest span checks.
#[derive(Clone, Copy)]
struct GuestArgs {
    base: *const u8,
    limit: usize,
}

impl GuestArgs {
    fn explicit(base: *const u8) -> Self {
        Self {
            base,
            limit: usize::MAX,
        }
    }

    unsafe fn thunk(all: *const u64, fixed: usize) -> Option<(Self, Self)> {
        #[cfg(target_arch = "x86_64")]
        let available = usize::MAX;
        #[cfg(not(target_arch = "x86_64"))]
        let available = {
            let (lo, hi) = crate::incoming_rsp();
            if lo != 0 && lo == all as u64 {
                (hi.saturating_sub(lo) / 8) as usize
            } else {
                12
            }
        };
        if fixed > available || !text_span(all, fixed, false) {
            return None;
        }
        let rest = Self {
            base: all.wrapping_add(fixed).cast(),
            limit: available - fixed,
        };
        Some((
            Self {
                base: all.cast(),
                limit: fixed,
            },
            rest,
        ))
    }

    unsafe fn validate(self, count: usize) -> MsgResult<()> {
        require(count <= self.limit && text_span(self.base.cast::<u64>(), count, false))
    }

    // Read only the declared width. In particular, a stack int32_t need not
    // have initialized bytes in the high half of its eight-byte Win64 slot.
    unsafe fn get<T: Copy>(self, slot: usize) -> T {
        self.base
            .wrapping_add(8 * slot)
            .cast::<T>()
            .read_unaligned()
    }
}

struct Arguments {
    words: Vec<u64>,
    strings: Vec<Vec<u16>>,
    remaining: usize,
}

impl Arguments {
    unsafe fn read(args: GuestArgs, types: &[Arg]) -> MsgResult<Self> {
        args.validate(types.len())?;
        let mut values = Self {
            words: Vec::with_capacity(types.len()),
            strings: Vec::new(),
            remaining: MAX_UNITS,
        };
        for (i, &kind) in types.iter().enumerate() {
            let word = match kind {
                Arg::Unused => 0,
                Arg::Integer => args.get::<u32>(i) as u64,
                Arg::Double | Arg::Date => args.get::<u64>(i),
                Arg::String => {
                    let src = args.get::<*const u16>(i);
                    let n = checked_terminated_len(src, values.remaining + 1)?;
                    if n > values.remaining {
                        return Err(U_INDEX_OUTOFBOUNDS_ERROR);
                    }
                    let text = checked_wide_input(src, n as i32)?;
                    values.pin(text)?
                }
            };
            values.words.push(word);
        }
        Ok(values)
    }

    fn pin(&mut self, mut text: Vec<u16>) -> MsgResult<u64> {
        self.remaining = self
            .remaining
            .checked_sub(text.len())
            .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
        text.try_reserve_exact(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        text.push(0);
        let ptr = text.as_ptr();
        self.strings.push(text);
        Ok(ptr as u64)
    }
}

fn skeleton(style: &[u16]) -> Option<&[u16]> {
    let first = style.iter().position(|&c| !pattern_space(c))?;
    style[first..].strip_prefix(&[b':' as u16, b':' as u16])
}

unsafe fn open_date(
    field: &Placeholder<'_>,
    locale: *const c_char,
    zone: Option<&[u16]>,
) -> MsgResult<NativeObject> {
    let mut err = 0;
    let resolved;
    let style = field.style;
    let (time_style, date_style, pattern) = if let Some(skeleton) = skeleton(style) {
        let create = native!("udatpg_open", (*const c_char, Status) -> Handle);
        let close = native!("udatpg_close", (Handle));
        let best = native!("udatpg_getBestPattern", (Handle, *const u16, i32, *mut u16, i32, Status) -> i32);
        let generator = NativeObject::new(create(locale, &mut err), close, err)?;
        resolved = collect_text(|out, cap, e| {
            best(
                generator.0,
                skeleton.as_ptr(),
                skeleton.len() as i32,
                out,
                cap,
                e,
            )
        })?;
        (-2, -2, resolved.as_slice())
    } else {
        let kind = if keyword(style, b"short") {
            3
        } else if keyword(style, b"medium") || trim(style).is_empty() {
            2
        } else if keyword(style, b"long") {
            1
        } else if keyword(style, b"full") {
            0
        } else {
            -2
        };
        match (field.field, kind) {
            (_, -2) => (-2, -2, style),
            (Field::Date, _) => (-1, kind, &[][..]),
            _ => (kind, -1, &[][..]),
        }
    };
    let create = native!("udat_open", (i32, i32, *const c_char, *const u16, i32, *const u16, i32, Status) -> Handle);
    let close = native!("udat_close", (Handle));
    let (id, len) = zone.map_or((null(), 0), |z| (z.as_ptr(), z.len() as i32));
    let fmt = create(
        time_style,
        date_style,
        locale,
        id,
        len,
        pattern.as_ptr(),
        pattern.len() as i32,
        &mut err,
    );
    NativeObject::new(fmt, close, err)
}

// UMessageFormat's C API has no timezone setter. For a guest-specific
// timezone, format each explicit date/time occurrence using native ICU with
// that zone, and pass its text as a new numbered argument. Distinct styles
// of the same date remain independent. Never mutate Apple's global default.
unsafe fn zoned_format(
    plan: &Plan<'_>,
    args: &mut Arguments,
    locale: *const c_char,
    zone: &[u16],
) -> MsgResult<NativeObject> {
    let format =
        native!("udat_format", (View, f64, *mut u16, i32, *mut UFieldPosition, Status) -> i32);
    let mut pattern = Vec::with_capacity(plan.pattern.len());
    let mut last = 0;
    for field in &plan.fields {
        if !matches!(field.field, Field::Date | Field::Time) {
            continue;
        }
        if args.words.len() > MAX_INDEX || field.range.start < last {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let date = open_date(field, locale, Some(zone))?;
        let value = f64::from_bits(args.words[field.index]);
        let text = collect_text(|out, cap, e| format(date.0, value, out, cap, null_mut(), e))?;
        if text.contains(&0) {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let word = args.pin(text)?;
        pattern.extend_from_slice(&plan.pattern[last..field.range.start]);
        pattern.push(OPEN);
        pattern.extend(args.words.len().to_string().encode_utf16());
        pattern.push(CLOSE);
        last = field.range.end;
        args.words.push(word);
    }
    pattern.extend_from_slice(&plan.pattern[last..]);
    for (index, &kind) in plan.slots.iter().enumerate() {
        if kind == Arg::Date {
            args.words[index] = 0; // now an unused slot, read by ICU as void*
        }
    }
    open(&pattern, locale, null_mut(), &mut 0)
}

// Darwin arm64 varargs occupy eight-byte stack slots for all of the types
// used here. Darwin x86_64 uses the System V register-save-area cursor.
// Mark all six general and eight vector argument registers exhausted so
// va_arg reads exclusively from our aligned, host-owned overflow area.
#[cfg(target_arch = "x86_64")]
#[repr(C)]
struct SysVList {
    gp_offset: u32,
    fp_offset: u32,
    overflow_arg_area: *mut u64,
    reg_save_area: *mut c_void,
}

#[cfg(target_arch = "x86_64")]
const _: () = assert!(std::mem::size_of::<SysVList>() == 24);

unsafe fn format_message(
    fmt: View,
    plan: &Plan<'_>,
    locale: *const c_char,
    zone: Option<&[u16]>,
    result: *mut u16,
    cap: i32,
    args: GuestArgs,
    err: &mut i32,
) -> MsgResult<i32> {
    let format = native!("umsg_vformat", (View, *mut u16, i32, *mut c_void, Status) -> i32);
    output(result, cap)?;
    let rewrite = zone.filter(|_| plan.has_dates && !plan.slots.is_empty());
    // The C formatter can resolve a named field using argument zero.
    // Rewriting a numbered date in such a pattern could change that alias.
    if rewrite.is_some() && plan.has_names {
        return Err(U_UNSUPPORTED_ERROR);
    }
    let mut values = Arguments::read(args, &plan.slots)?;
    let replacement;
    let fmt = if let Some(zone) = rewrite {
        replacement = zoned_format(plan, &mut values, locale, zone)?;
        replacement.0.cast_const()
    } else {
        fmt
    };
    #[cfg(target_arch = "x86_64")]
    let mut list = SysVList {
        gp_offset: 48,
        fp_offset: 176,
        overflow_arg_area: values.words.as_mut_ptr(),
        reg_save_area: null_mut(),
    };
    #[cfg(target_arch = "x86_64")]
    let ap = std::ptr::addr_of_mut!(list).cast();
    #[cfg(target_arch = "aarch64")]
    let ap = values.words.as_mut_ptr().cast();
    dates::output(result, cap, |out| format(fmt, out, cap, ap, err))
}

// The ICU umsg_vparse API accepts only unbounded output pointers, and
// selects their widths *after* parsing. Match MessageFormat::parse with
// native typed field parsers, then validate every write before committing.
// The parsed value of "{0,number}" can be int32, int64 or double.
#[derive(Clone, Copy)]
enum Parsed<'a> {
    Long(i32),
    Int64(i64),
    Double(f64),
    Text(&'a [u16]),
}

impl Parsed<'_> {
    unsafe fn writable(self, dst: *mut u8) -> bool {
        let len = match self {
            Self::Long(_) => 4,
            Self::Int64(_) | Self::Double(_) => 8,
            Self::Text(text) => (text.len() + 1) * 2,
        };
        text_span(dst, len, true)
    }

    unsafe fn write(self, dst: *mut u8) {
        match self {
            Self::Long(n) => dst.cast::<i32>().write_unaligned(n),
            Self::Int64(n) => dst.cast::<i64>().write_unaligned(n),
            Self::Double(n) => dst.cast::<f64>().write_unaligned(n),
            Self::Text(text) => {
                std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), dst, text.len() * 2);
                dst.cast::<u16>().add(text.len()).write_unaligned(0);
            }
        }
    }
}

unsafe fn open_number(field: &Placeholder<'_>, locale: *const c_char) -> MsgResult<NativeObject> {
    let style = field.style;
    let mode = match field.field {
        Field::Spellout => 5,
        Field::Ordinal => 6,
        Field::Duration => 7,
        Field::Number if trim(style).is_empty() || keyword(style, b"integer") => 1,
        Field::Number if keyword(style, b"currency") => 2,
        Field::Number if keyword(style, b"percent") => 3,
        Field::Number if skeleton(style).is_none() => 0,
        // LocalizedNumberFormatterAsFormat::parseObject reports no
        // progress for skeletons, which the C wrapper maps to a parse error.
        Field::Number => return Err(U_MESSAGE_PARSE_ERROR),
        _ => return Err(U_UNSUPPORTED_ERROR),
    };
    let create = native!("unum_open", (i32, *const u16, i32, *const c_char, *mut UParseError, Status) -> Handle);
    let close = native!("unum_close", (Handle));
    let pattern = if mode == 0 { style } else { &[] };
    let mut err = 0;
    let raw = create(
        mode,
        pattern.as_ptr(),
        pattern.len() as i32,
        locale,
        null_mut(),
        &mut err,
    );
    let fmt = NativeObject::new(raw, close, err)?;
    if field.field == Field::Number && keyword(style, b"integer") {
        let set = native!("unum_setAttribute", (Handle, i32, i32));
        set(fmt.0, 6, 0); // UNUM_MAX_FRACTION_DIGITS
        set(fmt.0, 2, 0); // UNUM_DECIMAL_ALWAYS_SHOWN
        set(fmt.0, 0, 1); // UNUM_PARSE_INT_ONLY
    } else if mode >= 5 && !style.is_empty() {
        let set = native!(
            "unum_setTextAttribute",
            (Handle, i32, *const u16, i32, Status)
        );
        // MessageFormat::makeRBNF ignores an unrecognized default ruleset.
        set(fmt.0, 6, style.as_ptr(), style.len() as i32, &mut err);
    }
    Ok(fmt)
}

unsafe fn number_value(
    field: &Placeholder<'_>,
    locale: *const c_char,
    source: &[u16],
    pos: &mut i32,
) -> MsgResult<Parsed<'static>> {
    let fmt = open_number(field, locale)?;
    let parse = native!("unum_parseToUFormattable", (View, Handle, *const u16, i32, *mut i32, Status) -> Handle);
    let close = native!("ufmt_close", (Handle));
    let kind = native!("ufmt_getType", (View, Status) -> i32);
    let mut err = 0;
    let value = parse(
        fmt.0,
        null_mut(),
        source.as_ptr(),
        source.len() as i32,
        pos,
        &mut err,
    );
    let value = NativeObject::new(value, close, err).map_err(|code| {
        if code == U_PARSE_ERROR {
            U_MESSAGE_PARSE_ERROR
        } else {
            code
        }
    })?;
    let result = match kind(value.0, &mut err) {
        1 => Parsed::Double(native!("ufmt_getDouble", (Handle, Status) -> f64)(
            value.0, &mut err,
        )),
        2 => Parsed::Long(native!("ufmt_getLong", (Handle, Status) -> i32)(
            value.0, &mut err,
        )),
        5 => Parsed::Int64(native!("ufmt_getInt64", (Handle, Status) -> i64)(
            value.0, &mut err,
        )),
        _ => return Err(U_UNSUPPORTED_ERROR),
    };
    if u_failure(err) {
        Err(err)
    } else {
        Ok(result)
    }
}

unsafe fn date_value(
    field: &Placeholder<'_>,
    locale: *const c_char,
    zone: Option<&[u16]>,
    source: &[u16],
    pos: &mut i32,
) -> MsgResult<Parsed<'static>> {
    let fmt = open_date(field, locale, zone)?;
    let parse = native!("udat_parse", (View, *const u16, i32, *mut i32, Status) -> f64);
    let mut err = 0;
    let date = parse(fmt.0, source.as_ptr(), source.len() as i32, pos, &mut err);
    match err {
        U_PARSE_ERROR => Err(U_MESSAGE_PARSE_ERROR),
        _ if u_failure(err) => Err(err),
        _ => Ok(Parsed::Double(date)),
    }
}

// ChoiceFormat parses the longest matching literal branch, with ties
// going to the first selector. Its numeric result is the selector's bound,
// even when that bound was exclusive. Nested arguments match their literal
// spelling and do not contribute further parsed values.
fn choice_value(style: &[u16], source: &[u16], pos: &mut i32) -> MsgResult<Parsed<'static>> {
    let rest = &source[*pos as usize..];
    let mut i = 0;
    let mut best = None;
    let mut longest = 0;
    while i < style.len() {
        let start = i;
        while i < style.len() && !matches!(style[i], 0x23 | 0x3c | 0x2264) {
            i += 1;
        }
        if i == style.len() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let number = trim(&style[start..i]);
        let bound = match number {
            [0x221e] | [0x2b, 0x221e] => f64::INFINITY,
            [0x2d, 0x221e] => f64::NEG_INFINITY,
            _ => {
                let text = String::from_utf16(number).map_err(|_| U_UNSUPPORTED_ERROR)?;
                if let Ok(small) = text.parse::<i16>() {
                    f64::from(small)
                } else {
                    text.parse::<f64>().map_err(|_| U_UNSUPPORTED_ERROR)?
                }
            }
        };
        i += 1;
        let mut begin = i;
        let mut matched = true;
        let mut n = 0;
        let mut depth = 0;
        while i < style.len() {
            match style[i] {
                0x7c if depth == 0 => break, // unquoted '|'
                OPEN => depth += 1,
                CLOSE if depth > 0 => depth -= 1,
                CLOSE => return Err(U_UNSUPPORTED_ERROR),
                // Nested styles have their own quoting rules, so do not
                // interpret apostrophes in them as ChoiceFormat syntax.
                QUOTE if depth > 0 => return Err(U_UNSUPPORTED_ERROR),
                QUOTE => {
                    i = quoted(style, i, Some(Field::Choice), |at| {
                        // In ICU's matchStringUntilLimitPart each chunk
                        // between SKIP_SYNTAX parts is compared from the
                        // same source offset.
                        matched &= rest.starts_with(&style[begin..at]);
                        n += at - begin;
                        begin = at + 1;
                    });
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        n += i - begin;
        if matched && rest.starts_with(&style[begin..i]) && n > longest && n <= rest.len() {
            best = Some(Parsed::Double(bound));
            longest = n;
            if n == rest.len() {
                break;
            }
        }
        i += 1;
    }
    *pos += longest as i32;
    best.ok_or(U_MESSAGE_PARSE_ERROR)
}

unsafe fn parse_values<'a>(
    plan: &Plan<'_>,
    locale: *const c_char,
    zone: Option<&[u16]>,
    source: &'a [u16],
) -> MsgResult<Vec<Parsed<'a>>> {
    let mut values = vec![Parsed::Long(0); plan.slots.len()];
    let mut count = 0;
    let mut pos = 0usize;
    let mut fields = plan
        .fields
        .iter()
        .filter(|field| field.top_level)
        .peekable();
    let first = fields
        .peek()
        .map_or(plan.pattern.len(), |field| field.range.start);
    let mut before = literal(&plan.pattern[..first]);
    while let Some(field) = fields.next() {
        if !source[pos..].starts_with(&before) {
            return Err(U_MESSAGE_PARSE_ERROR);
        }
        pos += before.len();
        let next = fields
            .peek()
            .map_or(plan.pattern.len(), |next| next.range.start);
        before = literal(&plan.pattern[field.range.end..next]);
        let value = if field.field == Field::String {
            // An intervening literal terminates the string at its *first*
            // match. Adjacent arguments do not trigger backtracking.
            let end = if before.is_empty() {
                source.len()
            } else {
                pos + source[pos..]
                    .windows(before.len())
                    .position(|w| w == before)
                    .ok_or(U_MESSAGE_PARSE_ERROR)?
            };
            let text = &source[pos..end];
            pos = end;
            // An unreplaced "{n}" token does not contribute to the count.
            if format!("{{{}}}", field.index)
                .encode_utf16()
                .eq(text.iter().copied())
            {
                continue;
            }
            Parsed::Text(text)
        } else {
            let mut consumed = pos as i32;
            let value = match field.field {
                Field::Date | Field::Time => {
                    date_value(field, locale, zone, source, &mut consumed)?
                }
                Field::Choice => choice_value(field.style, source, &mut consumed)?,
                // ICU cannot parse plural/select arguments. Its public
                // parse overload maps lack of progress to this status.
                Field::Plural | Field::Select => return Err(U_MESSAGE_PARSE_ERROR),
                _ => number_value(field, locale, source, &mut consumed)?,
            };
            if consumed <= pos as i32 || consumed as usize > source.len() {
                return Err(U_MESSAGE_PARSE_ERROR);
            }
            pos = consumed as usize;
            value
        };
        values[field.index] = value;
        count = count.max(field.index + 1);
    }
    // Like MessageFormat, accept trailing unconsumed source after the
    // pattern, but reject parses that made no progress at all.
    if !source[pos..].starts_with(&before) || pos + before.len() == 0 {
        return Err(U_MESSAGE_PARSE_ERROR);
    }
    values.truncate(count);
    Ok(values)
}

unsafe fn parse_message(
    plan: &Plan<'_>,
    locale: *const c_char,
    zone: Option<&[u16]>,
    source: *const u16,
    length: i32,
    count: Option<*mut i32>,
    args: GuestArgs,
) -> MsgResult<()> {
    if let Some(count) = count {
        require(text_span(count, 1, true))?;
    }
    let input = guest_text(source, length)?;
    let values = match parse_values(plan, locale, zone, &input) {
        Ok(values) => values,
        Err(code) => {
            if let Some(count) = count {
                count.write_unaligned(0);
            }
            return Err(code);
        }
    };
    args.validate(values.len())?;
    let mut destinations = Vec::with_capacity(values.len());
    for (i, &value) in values.iter().enumerate() {
        let dst = args.get::<*mut u8>(i);
        require(value.writable(dst))?;
        destinations.push(dst);
    }
    if let Some(count) = count {
        count.write_unaligned(values.len() as i32);
    }
    for (value, dest) in values.into_iter().zip(destinations) {
        value.write(dest);
    }
    Ok(())
}

enum Operation {
    Format {
        result: *mut u16,
        cap: i32,
    },
    Parse {
        source: *const u16,
        len: i32,
        count: Option<*mut i32>,
    },
}

impl Operation {
    unsafe fn apply(
        self,
        fmt: View,
        pattern: &[u16],
        locale: *const c_char,
        zone: Option<&[u16]>,
        args: GuestArgs,
        err: &mut i32,
    ) -> MsgResult<i32> {
        let plan = Plan::new(pattern)?;
        if plan.has_names && matches!(self, Self::Parse { .. }) {
            return Err(U_ARGUMENT_TYPE_MISMATCH);
        }
        match self {
            Self::Format { result, cap } => {
                format_message(fmt, &plan, locale, zone, result, cap, args, err)
            }
            Self::Parse { source, len, count } => {
                parse_message(&plan, locale, zone, source, len, count, args)?;
                Ok(0)
            }
        }
    }

    unsafe fn for_handle(self, fmt: View, args: GuestArgs, status: Status) -> i32 {
        with_status(status, -1, |err| {
            let get = native!("umsg_toPattern", (View, *mut u16, i32, Status) -> i32);
            numbers::with_message(fmt, |zone, locale| {
                let pattern = collect_text(|out, cap, e| get(fmt, out, cap, e))?;
                self.apply(fmt, &pattern, locale, zone, args, err)
            })
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
        })
    }

    unsafe fn for_pattern(
        self,
        locale: *const c_char,
        pattern: *const u16,
        len: i32,
        parse_error: *mut UParseError,
        args: GuestArgs,
        status: Status,
    ) -> i32 {
        with_status(status, -1, |err| {
            let pattern = guest_text(pattern, len)?;
            let locale = locale::optional_locale(locale)?;
            let name = if locale.is_null() {
                None
            } else {
                Some(std::ffi::CStr::from_ptr(locale).to_owned())
            };
            let name = numbers::registered_locale(name)?;
            let locale = name.as_ref().map_or(null(), |s| s.as_ptr());
            let fmt = open(&pattern, locale, parse_error, err)?;
            let zone = dates::default_zone();
            self.apply(fmt.0, &pattern, locale, zone.as_deref(), args, err)
        })
    }
}

// Both convenience C varargs families put the optional UParseError *before*
// status. The explicit-list WithError pair below differs in the ordering of
// ap and parse_error, exactly as declared in include/icu.h.
unsafe fn convenience(all: *const u64, with_error: bool, parse: bool) -> i32 {
    let Some((fixed, args)) = GuestArgs::thunk(all, 6 + usize::from(with_error)) else {
        return -1;
    };
    let locale = fixed.get::<*const c_char>(0);
    let pattern = fixed.get::<*const u16>(1);
    let length = fixed.get::<i32>(2);
    let text = fixed.get::<*mut u16>(3);
    let size = fixed.get::<i32>(4);
    let parse_error = if with_error {
        fixed.get::<*mut UParseError>(5)
    } else {
        null_mut()
    };
    let status = fixed.get::<Status>(fixed.limit - 1);
    let operation = if parse {
        Operation::Parse {
            source: text,
            len: size,
            count: None,
        }
    } else {
        Operation::Format {
            result: text,
            cap: size,
        }
    };
    operation.for_pattern(locale, pattern, length, parse_error, args, status)
}

win64_varargs_thunk!(u_formatMessage => format_impl);
unsafe extern "win64" fn format_impl(all: *const u64) -> i32 {
    convenience(all, false, false)
}

win64_varargs_thunk!(u_formatMessageWithError => format_error_impl);
unsafe extern "win64" fn format_error_impl(all: *const u64) -> i32 {
    convenience(all, true, false)
}

win64_varargs_thunk!(u_parseMessage => parse_impl, ());
unsafe extern "win64" fn parse_impl(all: *const u64) {
    convenience(all, false, true);
}

win64_varargs_thunk!(u_parseMessageWithError => parse_error_impl, ());
unsafe extern "win64" fn parse_error_impl(all: *const u64) {
    convenience(all, true, true);
}

win64_varargs_thunk!(umsg_format => handle_format_impl);
unsafe extern "win64" fn handle_format_impl(all: *const u64) -> i32 {
    let Some((fixed, args)) = GuestArgs::thunk(all, 4) else {
        return -1;
    };
    let fmt = fixed.get::<View>(0);
    let result = fixed.get::<*mut u16>(1);
    let cap = fixed.get::<i32>(2);
    let status = fixed.get::<Status>(3);
    Operation::Format { result, cap }.for_handle(fmt, args, status)
}

win64_varargs_thunk!(umsg_parse => handle_parse_impl, ());
unsafe extern "win64" fn handle_parse_impl(all: *const u64) {
    let Some((fixed, args)) = GuestArgs::thunk(all, 5) else {
        return;
    };
    let fmt = fixed.get::<View>(0);
    let source = fixed.get::<*const u16>(1);
    let len = fixed.get::<i32>(2);
    let count = Some(fixed.get::<*mut i32>(3));
    let status = fixed.get::<Status>(4);
    Operation::Parse { source, len, count }.for_handle(fmt, args, status);
}

pub unsafe extern "win64" fn u_vformatMessage(
    locale: *const c_char,
    pattern: *const u16,
    pattern_len: i32,
    result: *mut u16,
    cap: i32,
    ap: *const u8,
    status: Status,
) -> i32 {
    Operation::Format { result, cap }.for_pattern(
        locale,
        pattern,
        pattern_len,
        null_mut(),
        GuestArgs::explicit(ap),
        status,
    )
}

pub unsafe extern "win64" fn u_vformatMessageWithError(
    locale: *const c_char,
    pattern: *const u16,
    pattern_len: i32,
    result: *mut u16,
    cap: i32,
    parse_error: *mut UParseError,
    ap: *const u8,
    status: Status,
) -> i32 {
    Operation::Format { result, cap }.for_pattern(
        locale,
        pattern,
        pattern_len,
        parse_error,
        GuestArgs::explicit(ap),
        status,
    )
}

pub unsafe extern "win64" fn u_vparseMessage(
    locale: *const c_char,
    pattern: *const u16,
    pattern_len: i32,
    source: *const u16,
    len: i32,
    ap: *const u8,
    status: Status,
) {
    Operation::Parse {
        source,
        len,
        count: None,
    }
    .for_pattern(
        locale,
        pattern,
        pattern_len,
        null_mut(),
        GuestArgs::explicit(ap),
        status,
    );
}

pub unsafe extern "win64" fn u_vparseMessageWithError(
    locale: *const c_char,
    pattern: *const u16,
    pattern_len: i32,
    source: *const u16,
    len: i32,
    ap: *const u8,
    parse_error: *mut UParseError,
    status: Status,
) {
    Operation::Parse {
        source,
        len,
        count: None,
    }
    .for_pattern(
        locale,
        pattern,
        pattern_len,
        parse_error,
        GuestArgs::explicit(ap),
        status,
    );
}

pub unsafe extern "win64" fn umsg_vformat(
    fmt: View,
    result: *mut u16,
    cap: i32,
    ap: *const u8,
    status: Status,
) -> i32 {
    Operation::Format { result, cap }.for_handle(fmt, GuestArgs::explicit(ap), status)
}

pub unsafe extern "win64" fn umsg_vparse(
    fmt: View,
    source: *const u16,
    len: i32,
    count: *mut i32,
    ap: *const u8,
    status: Status,
) {
    Operation::Parse {
        source,
        len,
        count: Some(count),
    }
    .for_handle(fmt, GuestArgs::explicit(ap), status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(8))]
    struct Odd([u8; 258]);

    impl Odd {
        fn new() -> Self {
            Self([0xa5; 258])
        }
        fn ptr<T>(&mut self) -> *mut T {
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }
        fn check(&self, written: usize) {
            assert_eq!(self.0[0], 0xa5);
            assert!(self.0[written + 1..].iter().all(|&b| b == 0xa5));
        }
        fn wide(text: &str) -> Self {
            let mut odd = Self::new();
            let units = wide(text);
            assert!(units.len() <= 128);
            for (i, unit) in units.into_iter().enumerate() {
                odd.0[1 + i * 2..3 + i * 2].copy_from_slice(&unit.to_le_bytes());
            }
            odd
        }
        fn words(words: &[u64]) -> Self {
            let mut odd = Self::new();
            assert!(words.len() <= 32);
            for (i, word) in words.iter().enumerate() {
                odd.0[1 + i * 8..9 + i * 8].copy_from_slice(&word.to_le_bytes());
            }
            odd
        }
        fn expect(&self, text: &str) {
            let expected = Self::wide(text);
            assert_eq!(self.0, expected.0);
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    #[test]
    fn registration_matches_all_message_entry_points() {
        for (name, expected) in [
            ("u_formatMessage", u_formatMessage as *const ()),
            (
                "u_formatMessageWithError",
                u_formatMessageWithError as *const (),
            ),
            ("u_parseMessage", u_parseMessage as *const ()),
            (
                "u_parseMessageWithError",
                u_parseMessageWithError as *const (),
            ),
            ("umsg_format", umsg_format as *const ()),
            ("umsg_parse", umsg_parse as *const ()),
            ("u_vformatMessage", u_vformatMessage as *const ()),
            (
                "u_vformatMessageWithError",
                u_vformatMessageWithError as *const (),
            ),
            ("u_vparseMessage", u_vparseMessage as *const ()),
            (
                "u_vparseMessageWithError",
                u_vparseMessageWithError as *const (),
            ),
            ("umsg_vformat", umsg_vformat as *const ()),
            ("umsg_vparse", umsg_vparse as *const ()),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(expected), "{name}");
        }
    }

    #[test]
    fn explicit_list_preserves_slot_types_and_unaligned_storage() {
        unsafe {
            let mut pattern = Odd::wide("{0}: {1,number,integer} / {2,number}");
            let mut text = Odd::wide("Ångström");
            let mut args = Odd::words(&[
                text.ptr::<u16>() as u64,
                0xdeadbeef_ffffcfc7,
                1234.5f64.to_bits(),
            ]);
            let mut out = Odd::new();
            let mut status = Odd::new();
            let err = status.ptr::<i32>();
            err.write_unaligned(0);
            let n = u_vformatMessage(
                c"en_US".as_ptr(),
                pattern.ptr(),
                -1,
                out.ptr(),
                128,
                args.ptr(),
                err,
            );
            let expected = "Ångström: -12,345 / 1,234.5";
            assert_eq!(n as usize, expected.encode_utf16().count());
            assert!(err.read_unaligned() <= 0);
            status.check(4);
            out.expect(expected);
            text.expect("Ångström");
            pattern.expect("{0}: {1,number,integer} / {2,number}");
            args.check(24);
        }
    }

    #[test]
    fn format_preflight_exact_fill_and_no_partial_overflow() {
        unsafe {
            let mut err = 0;
            let pat = wide("Hello {0}!");
            let who = wide("world");
            let args = [who.as_ptr() as u64];
            let mut out = [0xaaaa_u16; 16];
            for (cap, code) in [
                (0, U_BUFFER_OVERFLOW_ERROR),
                (5, U_BUFFER_OVERFLOW_ERROR),
                (12, U_STRING_NOT_TERMINATED_WARNING),
                (16, 0),
            ] {
                err = 0;
                out.fill(0xaaaa);
                let dst = if cap == 0 {
                    null_mut()
                } else {
                    out.as_mut_ptr()
                };
                let n = u_vformatMessage(
                    c"en_US".as_ptr(),
                    pat.as_ptr(),
                    -1,
                    dst,
                    cap,
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert_eq!((n, err), (12, code), "capacity {cap}");
                let len = match cap {
                    12 => 12,
                    16 => 13,
                    _ => 0,
                };
                assert_eq!(&out[..len], &wide("Hello world!")[..len]);
                assert!(out[len..].iter().all(|&c| c == 0xaaaa));
            }
            assert_eq!(
                u_vformatMessage(null(), null(), -1, null_mut(), 1, null(), &mut err),
                -1
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn numbered_branches_quotes_and_reordered_holes() {
        unsafe {
            let value = wide("A");
            let male = wide("male");
            let name = value.as_ptr() as u64;
            for (message, args, expected) in [
                ("('{0}')'' {0}", [name, 0], "({0})' A"),
                ("{1} {1}", [0xaaaaaaaa_aaaaaaaa, name], "A A"),
                (
                    "{1,select,male{Mr {0}} other{Mx {0}}}",
                    [name, male.as_ptr() as u64],
                    "Mr A",
                ),
                (
                    "{1,choice,0#none|1#one {0}|1<many {0}}",
                    [name, 2f64.to_bits()],
                    "many A",
                ),
                (
                    "{0,plural,one{{1,number,integer} item} other{{1,number,integer} items}}",
                    [2f64.to_bits(), 42],
                    "42 items",
                ),
                (
                    "{0,selectordinal,one{#st} two{#nd} few{#rd} other{#th}}",
                    [3f64.to_bits(), 0],
                    "3rd",
                ),
                (
                    "{0,number,::precision-integer}",
                    [42.6f64.to_bits(), 0],
                    "43",
                ),
                ("no fields", [0, 0], "no fields"),
            ] {
                let pat = wide(message);
                let mut out = Odd::new();
                let mut err = 0;
                let n = u_vformatMessage(
                    c"en_US".as_ptr(),
                    pat.as_ptr(),
                    -1,
                    out.ptr(),
                    128,
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert!(err <= 0, "{message} error {err}");
                assert_eq!(n as usize, expected.encode_utf16().count(), "{message}");
                out.expect(expected);
            }
        }
    }

    #[test]
    fn parse_keeps_native_runtime_widths_and_text_terminator() {
        unsafe {
            let mut status = Odd::new();
            let err = status.ptr::<i32>();
            err.write_unaligned(0);
            let pat = wide("{0} [{1,number}] [{2,number}] [{3,number}] [{4,number,integer}]");
            let mut src = Odd::wide("Tea [42] [42.125] [10000000000] [-12] trailing");
            let mut text = Odd::new();
            let mut int = Odd::new();
            let mut double = Odd::new();
            let mut large = Odd::new();
            let mut negative = Odd::new();
            let mut args = Odd::words(&[
                text.ptr::<u16>() as u64,
                int.ptr::<i32>() as u64,
                double.ptr::<f64>() as u64,
                large.ptr::<i64>() as u64,
                negative.ptr::<i32>() as u64,
            ]);
            u_vparseMessage(
                c"en_US".as_ptr(),
                pat.as_ptr(),
                -1,
                src.ptr(),
                -1,
                args.ptr(),
                err,
            );
            assert!(err.read_unaligned() <= 0, "error {}", err.read_unaligned());
            status.check(4);
            text.expect("Tea");
            assert_eq!(int.ptr::<i32>().read_unaligned(), 42);
            int.check(4);
            assert_eq!(double.ptr::<f64>().read_unaligned(), 42.125);
            double.check(8);
            assert_eq!(large.ptr::<i64>().read_unaligned(), 10_000_000_000);
            large.check(8);
            assert_eq!(negative.ptr::<i32>().read_unaligned(), -12);
            negative.check(4);
        }
    }

    #[test]
    fn parse_failure_or_invalid_destination_is_transactional() {
        unsafe {
            let pattern = wide("{0,number} and {1}");
            let mut err = 0;
            let fmt = umsg_open(
                pattern.as_ptr(),
                -1,
                c"en_US".as_ptr(),
                null_mut(),
                &mut err,
            );
            assert!(!fmt.is_null() && err <= 0);
            let mut dest = Odd::new();
            let args = [dest.ptr::<i32>() as u64, 0];
            let mut count = 777;
            umsg_vparse(
                fmt,
                wide("14 nonsense").as_ptr(),
                -1,
                &mut count,
                args.as_ptr().cast(),
                &mut err,
            );
            assert_eq!((count, err), (0, U_MESSAGE_PARSE_ERROR));
            dest.check(0);
            count = 777;
            err = 0;
            umsg_vparse(
                fmt,
                wide("14 and tea").as_ptr(),
                -1,
                &mut count,
                args.as_ptr().cast(),
                &mut err,
            );
            assert_eq!((count, err), (777, U_ILLEGAL_ARGUMENT_ERROR));
            dest.check(0);
            err = 0;
            umsg_vparse(
                fmt,
                wide("14 and tea").as_ptr(),
                -1,
                null_mut(),
                args.as_ptr().cast(),
                &mut err,
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            dest.check(0);
            umsg_close(fmt);
        }
    }

    #[test]
    fn parse_error_uses_opposite_with_error_list_order_and_sticky_status() {
        unsafe {
            let pat = wide("broken {");
            let mut parse = Odd::new();
            let mut out = Odd::new();
            let mut err = 0;
            let n = u_vformatMessageWithError(
                c"en_US".as_ptr(),
                pat.as_ptr(),
                -1,
                out.ptr(),
                128,
                parse.ptr(),
                null(),
                &mut err,
            );
            assert_eq!(n, -1);
            assert_eq!(err, 0x10109); // U_UNMATCHED_BRACES
            let first = parse.ptr::<UParseError>().read_unaligned();
            assert_eq!((first.line, first.offset), (0, 0));
            parse.check(std::mem::size_of::<UParseError>());
            let mut another = Odd::new();
            err = 0;
            u_vparseMessageWithError(
                c"en_US".as_ptr(),
                pat.as_ptr(),
                -1,
                null(),
                -1,
                null(),
                another.ptr(),
                &mut err,
            );
            assert_eq!(err, 0x10109);
            assert_eq!(parse.0, another.0);
            out.check(0);
            err = U_PARSE_ERROR;
            assert_eq!(
                u_vformatMessage(null(), null(), -7, out.ptr(), 128, null(), &mut err),
                -1
            );
            assert_eq!(err, U_PARSE_ERROR);
            assert_eq!(
                u_vformatMessage(null(), null(), -7, out.ptr(), 128, null(), null_mut()),
                -1
            );
            out.check(0);
        }
    }

    #[test]
    fn named_fields_consume_no_slots_in_the_c_formatter() {
        unsafe {
            let guest = wide("Guest");
            let args = [guest.as_ptr() as u64];
            let slot = args.as_ptr().cast();
            for (pattern, ap, expected) in [
                ("Item {name,number,integer}", null(), "Item {name}"),
                ("{性別,select,a{A} other{B}}", null(), "{性別}"),
                ("{0}: {name} {123456789x}", slot, "Guest: Guest Guest"),
                ("{0,select,a{A} other{{value}}}", slot, "Guest"),
            ] {
                let mut err = 0;
                let mut out = Odd::new();
                let n = u_vformatMessage(
                    c"en_US".as_ptr(),
                    wide(pattern).as_ptr(),
                    -1,
                    out.ptr(),
                    128,
                    ap,
                    &mut err,
                );
                assert!(err <= 0, "{pattern} error {err}");
                assert_eq!(n as usize, expected.encode_utf16().count(), "{pattern}");
                out.expect(expected);
            }

            let pattern: Vec<u16> = "{name} {0,date,short}".encode_utf16().collect();
            let zone: Vec<u16> = "GMT+05:30".encode_utf16().collect();
            let locale = c"en_US".as_ptr();
            let mut err = 0;
            let fmt = open(&pattern, locale, null_mut(), &mut err).unwrap();
            let mut out = Odd::new();
            let result = Operation::Format {
                result: out.ptr(),
                cap: 128,
            }
            .apply(
                fmt.0,
                &pattern,
                locale,
                Some(&zone),
                GuestArgs::explicit(null()),
                &mut err,
            );
            assert_eq!(result, Err(U_UNSUPPORTED_ERROR));
            out.check(0);
        }
    }

    #[test]
    fn ambiguous_and_invalid_fields_are_rejected_before_slot_access() {
        unsafe {
            for (pattern, expected) in [
                ("{0} {0,number}", U_ARGUMENT_TYPE_MISMATCH),
                ("{0}", U_ILLEGAL_ARGUMENT_ERROR),
                ("{0,number}", U_ILLEGAL_ARGUMENT_ERROR),
            ] {
                let mut err = 0;
                let mut out = Odd::new();
                let n = u_vformatMessage(
                    c"en_US".as_ptr(),
                    wide(pattern).as_ptr(),
                    -1,
                    out.ptr(),
                    128,
                    null(),
                    &mut err,
                );
                assert_eq!((n, err), (-1, expected), "{pattern}");
                out.check(0);
            }
            for (pattern, source, expected) in [
                (
                    "{0,plural,one{one} other{many}}",
                    "many",
                    U_MESSAGE_PARSE_ERROR,
                ),
                ("{0,select,a{A} other{B}}", "A", U_MESSAGE_PARSE_ERROR),
                (
                    "{0,number,::precision-integer}",
                    "42",
                    U_MESSAGE_PARSE_ERROR,
                ),
                ("{name}", "tea", U_ARGUMENT_TYPE_MISMATCH),
                ("{0}", "", U_MESSAGE_PARSE_ERROR),
            ] {
                let mut err = 0;
                u_vparseMessage(
                    c"en_US".as_ptr(),
                    wide(pattern).as_ptr(),
                    -1,
                    wide(source).as_ptr(),
                    -1,
                    null(),
                    &mut err,
                );
                assert_eq!(err, expected, "{pattern}");
            }
        }
    }

    #[test]
    fn rule_based_currency_percent_and_special_number_parse_widths() {
        unsafe {
            let low_word = |n: u32| 0xa5a5_a5a5_0000_0000u64 | n as u64;
            for (pattern, source, expected) in [
                ("{0,number,currency}", "$12.50", 12.5f64.to_bits()),
                ("{0,number,currency}", "$12.00", low_word(12)),
                ("{0,number,percent}", "75%", 0.75f64.to_bits()),
                ("{0,number,percent}", "100%", low_word(1)),
                ("{0,number,#,##0.00}", "1,234.00", low_word(1234)),
                ("{0,spellout}", "forty-two", low_word(42)),
                ("{0,ordinal}", "42nd", low_word(42)),
                ("{0,duration}", "1:02:03", low_word(3723)),
                ("{0,number}", "-0", (-0.0f64).to_bits()),
                ("{0,number}", "∞", f64::INFINITY.to_bits()),
                ("{0,number}", "1.25E10", 12_500_000_000),
            ] {
                let mut err = 0;
                let mut value = Odd::new();
                let args = [value.ptr::<u64>() as u64];
                u_vparseMessage(
                    c"en_US".as_ptr(),
                    wide(pattern).as_ptr(),
                    -1,
                    wide(source).as_ptr(),
                    -1,
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert!(err <= 0, "{pattern} error {err}");
                assert_eq!(
                    value.ptr::<u64>().read_unaligned(),
                    expected,
                    "{pattern} {source}"
                );
                value.check(8);
            }
        }
    }

    #[test]
    fn unbounded_string_outputs_preserve_holes_and_count_only_real_matches() {
        unsafe {
            for (pattern, source, expected_count, first, second) in [
                ("{0}{1}", "hello", 2, Some("hello"), Some("")),
                ("{0}-{1}", "A-B", 2, Some("A"), Some("B")),
                ("{0}", "{0}", 0, None, None),
                ("{1}", "B", 2, None, Some("B")),
                ("('{0}')'' {0}", "({0})' hi", 1, Some("hi"), None),
            ] {
                let mut err = 0;
                let pat = wide(pattern);
                let fmt = umsg_open(pat.as_ptr(), -1, c"en_US".as_ptr(), null_mut(), &mut err);
                assert!(!fmt.is_null() && err <= 0);
                let mut count = Odd::new();
                let mut a = Odd::new();
                let mut b = Odd::new();
                let args = [a.ptr::<u16>() as u64, b.ptr::<u16>() as u64];
                umsg_vparse(
                    fmt,
                    wide(source).as_ptr(),
                    -1,
                    count.ptr(),
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert!(err <= 0, "{pattern} error {err}");
                assert_eq!(count.ptr::<i32>().read_unaligned(), expected_count);
                count.check(4);
                if let Some(text) = first {
                    a.expect(text);
                } else if expected_count > 0 {
                    assert_eq!(a.ptr::<i32>().read_unaligned(), 0);
                    a.check(4);
                } else {
                    a.check(0);
                }
                if let Some(text) = second {
                    b.expect(text);
                } else {
                    b.check(0);
                }
                umsg_close(fmt);
            }
        }
    }

    #[test]
    fn choice_parsing_uses_longest_branch_and_returns_its_double_bound() {
        unsafe {
            for (pattern, source, bound) in [
                (
                    "{0,choice,0#one|1#one hundred|1<many}",
                    "one hundred more",
                    1.0,
                ),
                ("{0,choice,0#one|1#one hundred|1<many}", "many", 1.0),
                ("{0,choice,1#AB|2#AB}", "AB", 1.0),
                (
                    "{0,choice,-∞#low|1.25≤mid|∞#high}",
                    "low",
                    f64::NEG_INFINITY,
                ),
                ("{0,choice,-∞#low|1.25≤mid|∞#high}", "mid", 1.25),
                ("x{0,choice,1#A{1}B|2#xyz}!", "xA{1}B!", 1.0),
            ] {
                let mut err = 0;
                let mut out = Odd::new();
                let slots = [out.ptr::<f64>() as u64];
                u_vparseMessage(
                    c"en_US".as_ptr(),
                    wide(pattern).as_ptr(),
                    -1,
                    wide(source).as_ptr(),
                    -1,
                    slots.as_ptr().cast(),
                    &mut err,
                );
                assert!(err <= 0, "{pattern} error {err}");
                assert_eq!(out.ptr::<f64>().read_unaligned(), bound);
                out.check(8);
            }
            let mut err = 0;
            u_vparseMessage(
                c"en_US".as_ptr(),
                wide("{0,choice,1#A'|'B|2#xyz}").as_ptr(),
                -1,
                wide("A|B").as_ptr(),
                -1,
                null(),
                &mut err,
            );
            assert_eq!(err, U_MESSAGE_PARSE_ERROR);
        }
    }

    #[test]
    fn guest_locale_selects_message_pattern_and_relative_date_defaults() {
        struct Restore(*const c_char);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    locale::set_default_locale(self.0).unwrap();
                }
            }
        }
        unsafe {
            let _restore = Restore(locale::optional_locale(null()).unwrap());
            locale::set_default_locale(c"de_DE".as_ptr()).unwrap();
            let args = [1234.5f64.to_bits()];
            let pattern = wide("{0,number}");
            for (name, decimal, cycle, tomorrow) in [
                (null(), "1.234,5", 2, "morgen"),
                (c"en_US".as_ptr(), "1,234.5", 1, "tomorrow"),
            ] {
                let mut err = 0;
                let mut text = Odd::new();
                let n = u_vformatMessage(
                    name,
                    pattern.as_ptr(),
                    -1,
                    text.ptr(),
                    128,
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert_eq!(n, 7);
                text.expect(decimal);
                let generator = udatpg_open(name, &mut err);
                assert_eq!(udatpg_getDefaultHourCycle(generator, &mut err), cycle);
                udatpg_close(generator);
                let relative = ureldatefmt_open(name, null_mut(), 0, 0x100, &mut err);
                let mut text = Odd::new();
                let n = dates::ureldatefmt_format(relative, 1.0, 4, text.ptr(), 128, &mut err);
                assert_eq!(n, tomorrow.len() as i32);
                text.expect(tomorrow);
                ureldatefmt_close(relative);
                assert!(!u_failure(err));
            }
        }
    }

    #[test]
    fn date_and_time_share_one_double_in_a_guest_zone() {
        unsafe {
            let pattern: Vec<u16> = "{0,date,yyyy-MM-dd} {0,time,HH:mm:ss}"
                .encode_utf16()
                .collect();
            let zone: Vec<u16> = "GMT+05:30".encode_utf16().collect();
            let locale = c"en_US".as_ptr();
            let mut err = 0;
            let fmt = open(&pattern, locale, null_mut(), &mut err).unwrap();
            let mut out = Odd::new();
            let slots = [0f64.to_bits()];
            let op = Operation::Format {
                result: out.ptr(),
                cap: 128,
            };
            let n = op
                .apply(
                    fmt.0,
                    &pattern,
                    locale,
                    Some(&zone),
                    GuestArgs::explicit(slots.as_ptr().cast()),
                    &mut err,
                )
                .unwrap();
            assert!(err <= 0);
            assert_eq!(n, 19);
            out.expect("1970-01-01 05:30:00");
            let one_field: Vec<u16> = "{0,date,yyyy-MM-dd HH:mm:ss}".encode_utf16().collect();
            let fmt = open(&one_field, locale, null_mut(), &mut err).unwrap();
            let mut date = Odd::new();
            let mut count = 0;
            let slots = [date.ptr::<f64>() as u64];
            let op = Operation::Parse {
                source: out.ptr(),
                len: n,
                count: Some(&mut count),
            };
            op.apply(
                fmt.0,
                &one_field,
                locale,
                Some(&zone),
                GuestArgs::explicit(slots.as_ptr().cast()),
                &mut err,
            )
            .unwrap();
            assert_eq!(count, 1);
            assert_eq!(date.ptr::<f64>().read_unaligned(), 0.0);
            date.check(8);
        }
    }

    #[test]
    fn convenience_thunks_consume_fixed_stack_slots_and_parse_error() {
        unsafe {
            let locale = c"en_US".as_ptr() as u64;
            let pattern = wide("{0} [{1,number,integer}]");
            let text = wide("Tea");
            let mut parse = Odd::new();
            let mut status = Odd::new();
            let err = status.ptr::<i32>();
            err.write_unaligned(0);
            for with_error in [false, true] {
                let mut dest = Odd::new();
                let mut slots = vec![
                    locale,
                    pattern.as_ptr() as u64,
                    u64::MAX,
                    dest.ptr::<u16>() as u64,
                    128,
                ];
                if with_error {
                    slots.push(parse.ptr::<UParseError>() as u64);
                }
                slots.extend([err as u64, text.as_ptr() as u64, 0xffee_ddcc_0000_002a]);
                let mut raw = Odd::words(&slots);
                let n = if with_error {
                    format_error_impl(raw.ptr())
                } else {
                    format_impl(raw.ptr())
                };
                assert!(err.read_unaligned() <= 0);
                assert_eq!(n, 8);
                dest.expect("Tea [42]");
                let mut parsed = Odd::new();
                let mut num = Odd::new();
                slots[4] = n as u64;
                let len = slots.len();
                slots[len - 2] = parsed.ptr::<u16>() as u64;
                slots[len - 1] = num.ptr::<i32>() as u64;
                let mut raw = Odd::words(&slots);
                if with_error {
                    parse_error_impl(raw.ptr());
                } else {
                    parse_impl(raw.ptr());
                }
                assert!(err.read_unaligned() <= 0);
                parsed.expect("Tea");
                assert_eq!(num.ptr::<i32>().read_unaligned(), 42);
                num.check(4);
            }
            status.check(4);
            parse.check(std::mem::size_of::<UParseError>());
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn direct_arm64_varargs_use_the_twelfth_slot_but_never_read_past_it() {
        unsafe {
            let mut err = 0i32;
            let mut out = Odd::new();
            let locale = c"en_US".as_ptr() as u64;
            let call = |pattern: &[u16], out: *mut u16, status: *mut i32| {
                u_formatMessage(
                    locale,
                    pattern.as_ptr() as u64,
                    u64::MAX,
                    out as u64,
                    128,
                    status as u64,
                    1,
                    2,
                    3,
                    4,
                    5,
                    0xdead_beef_0000_0006,
                )
            };
            // Six fixed slots leave exactly six arguments when a direct
            // native call has no translated guest stack window.
            let six = wide("{5,number,integer} {0,number,integer}");
            assert_eq!(call(&six, out.ptr(), &mut err), 3);
            out.expect("6 1");
            assert!(!u_failure(err));
            let seven = wide("{6,number,integer}");
            assert_eq!(call(&seven, out.ptr(), &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            out.expect("6 1");
        }
    }

    #[test]
    fn handle_thunks_follow_clone_pattern_locale_and_close() {
        unsafe {
            let pattern = wide("{0,number}");
            let mut err = 0;
            let original = umsg_open(
                pattern.as_ptr(),
                -1,
                c"en_US".as_ptr(),
                null_mut(),
                &mut err,
            );
            assert!(!original.is_null() && err <= 0);
            let clone = umsg_clone(original, &mut err);
            assert!(!clone.is_null() && err <= 0);
            umsg_close(original);
            let mut out = Odd::new();
            let number = [12.5f64.to_bits()];
            umsg_setLocale(clone, c"de_DE".as_ptr());
            // A cached explicit number formatter retains the old locale until
            // a new pattern is applied.
            let n = umsg_vformat(clone, out.ptr(), 128, number.as_ptr().cast(), &mut err);
            assert_eq!(n, 4);
            out.expect("12.5");
            umsg_applyPattern(clone, pattern.as_ptr(), -1, null_mut(), &mut err);
            assert!(err <= 0);
            let mut formatted = Odd::new();
            let mut raw = Odd::words(&[
                clone as u64,
                formatted.ptr::<u16>() as u64,
                128,
                (&mut err as *mut i32) as u64,
                12.5f64.to_bits(),
            ]);
            assert_eq!(handle_format_impl(raw.ptr()), 4);
            assert!(err <= 0);
            formatted.expect("12,5");
            let mut count = 0i32;
            let mut date = Odd::new();
            let mut raw = Odd::words(&[
                clone as u64,
                formatted.ptr::<u16>() as u64,
                4,
                (&mut count as *mut i32) as u64,
                (&mut err as *mut i32) as u64,
                date.ptr::<f64>() as u64,
            ]);
            handle_parse_impl(raw.ptr());
            assert!(err <= 0);
            assert_eq!(count, 1);
            assert_eq!(date.ptr::<f64>().read_unaligned(), 12.5);
            date.check(8);
            umsg_close(clone);
            err = 0;
            assert_eq!(
                umsg_vformat(clone, out.ptr(), 128, number.as_ptr().cast(), &mut err),
                -1
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            out.expect("12.5");
        }
    }
}
