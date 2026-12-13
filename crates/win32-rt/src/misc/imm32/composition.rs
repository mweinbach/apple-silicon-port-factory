// Wine 12.0-rc2 dlls/imm32/{imm.c,ime.c}, include/immdev.h.
// Copyright 1998 Patrik Stridvall, 2002, 2003, 2007 CodeWeavers, Aric Stewart,
// 2023 Rémi Bernon for CodeWeavers. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;
use crate::strings::le_u32;
use blocks::{field, sized, wide_units, Locked};

pub(super) const HEADER_SIZE: usize = 100;
const READING: usize = 0;
const COMPOSING: usize = 1;
const RESULT_READING: usize = 2;
const RESULT: usize = 3;
// COMPOSITIONSTRING length/offset pairs, in bytes from the start of the
// structure. The strings count UTF-16 units, clauses and attributes count bytes.
const FIELDS: [(usize, usize, Option<usize>); 4] = [
    (20, 12, Some(4)),
    (44, 36, Some(28)),
    (68, 60, None),
    (84, 76, None),
];

#[derive(Default)]
struct Text {
    utf16: Vec<u8>,
    clauses: Vec<u8>,
    attrs: Vec<u8>,
}

#[derive(Default)]
struct Composition {
    strings: [Text; 4],
    cursor: u32,
    delta: u32,
    private: Vec<u8>,
}

fn put(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn append(data: &mut Vec<u8>, at: usize, field: &[u8], width: usize) -> Option<()> {
    if !field.is_empty() {
        let offset = u32::try_from(data.len()).ok()?;
        offset.checked_add(u32::try_from(field.len()).ok()?)?;
        data.try_reserve(field.len()).ok()?;
        put(data, at, (field.len() / width) as u32);
        put(data, at + 4, offset);
        data.extend_from_slice(field);
    }
    Some(())
}

impl Composition {
    fn read(input: &InputContext) -> Option<Self> {
        let block = Locked::new(input.comp_str)?;
        let data = sized(block.bytes(), HEADER_SIZE)?;
        let mut composition = Self {
            cursor: le_u32(data, 52)?,
            delta: le_u32(data, 56)?,
            private: blocks::copy_bytes(field(data, HEADER_SIZE, 92, 1)?)?,
            ..Self::default()
        };
        for (text, (string, clause, attr)) in composition.strings.iter_mut().zip(FIELDS) {
            text.utf16 = blocks::copy_bytes(field(data, HEADER_SIZE, string, 2)?)?;
            text.clauses = blocks::copy_bytes(field(data, HEADER_SIZE, clause, 1)?)?;
            if let Some(at) = attr {
                text.attrs = blocks::copy_bytes(field(data, HEADER_SIZE, at, 1)?)?;
            }
        }
        Some(composition)
    }

    fn write(&self, input: &mut InputContext) -> Option<()> {
        let mut bytes = vec![0u8; HEADER_SIZE];
        put(&mut bytes, 52, self.cursor);
        put(&mut bytes, 56, self.delta);
        for (text, (string, clause, attr)) in self.strings.iter().zip(FIELDS) {
            append(&mut bytes, string, &text.utf16, 2)?;
            append(&mut bytes, clause, &text.clauses, 1)?;
            if let Some(at) = attr {
                append(&mut bytes, at, &text.attrs, 1)?;
            }
        }
        append(&mut bytes, 92, &self.private, 1)?;
        let size = u32::try_from(bytes.len()).ok()?;
        put(&mut bytes, 0, size);
        let handle = unsafe { ImmReSizeIMCC(input.comp_str as HANDLE, size) };
        if handle.is_null() {
            return None;
        }
        input.comp_str = handle as usize;
        Locked::new(input.comp_str)?.write(&bytes)
    }
}

// Traverse Unicode scalar boundaries once. The guest ACP is UTF-8. A/W
// offsets and attribute arrays count bytes and UTF-16 units respectively.
fn widths(ch: char, to_ansi: bool) -> (usize, usize) {
    if to_ansi {
        (ch.len_utf16(), ch.len_utf8())
    } else {
        (ch.len_utf8(), ch.len_utf16())
    }
}

fn map_offsets(utf16: &[u8], offsets: &[u8], to_ansi: bool) -> Option<Vec<u8>> {
    if offsets.len() % 4 != 0 || offsets.len() / 4 > utf16.len() / 2 + 1 {
        return None;
    }
    let mut chars = char::decode_utf16(wide_units(utf16));
    let (mut source, mut dest) = (0usize, 0usize);
    let mut result = Vec::new();
    result.try_reserve_exact(offsets.len()).ok()?;
    for at in (0..offsets.len()).step_by(4) {
        let position = le_u32(offsets, at)? as usize;
        while source < position {
            let ch = chars.next()?.unwrap_or(char::REPLACEMENT_CHARACTER);
            let (from, to) = widths(ch, to_ansi);
            source += from;
            dest += to;
        }
        if source != position {
            return None; // decreasing offset or one inside a multi-unit scalar
        }
        result.extend_from_slice(&u32::try_from(dest).ok()?.to_le_bytes());
    }
    Some(result)
}

fn map_attributes(utf16: &[u8], attrs: &[u8], to_ansi: bool, limit: usize) -> Option<Vec<u8>> {
    if attrs.is_empty() {
        return Some(Vec::new());
    }
    if to_ansi && attrs.len() != utf16.len() / 2 {
        return None;
    }
    let mut source = 0;
    let mut result = Vec::new();
    for value in char::decode_utf16(wide_units(utf16)) {
        let (from, to) = widths(value.unwrap_or(char::REPLACEMENT_CHARACTER), to_ansi);
        let group = attrs.get(source..source + from)?;
        if !to_ansi && group.iter().any(|&a| a != group[0]) {
            return None;
        }
        let n = to.min(limit - result.len());
        result.try_reserve(n).ok()?;
        result.resize(result.len() + n, group[0]);
        if to_ansi && result.len() == limit {
            return Some(result);
        }
        source += from;
    }
    (source == attrs.len()).then_some(result)
}

// Keep the API return value separate from the prefix that fits the guest
// buffer. No output is allocated for size, cursor, or delta queries.
struct Query {
    value: i32,
    bytes: Vec<u8>,
    insufficient: bool,
}

impl Query {
    fn scalar(value: usize) -> Option<Self> {
        Some(Self {
            value: value.try_into().ok()?,
            bytes: Vec::new(),
            insufficient: false,
        })
    }

    fn converted(bytes: Vec<u8>) -> Option<Self> {
        Some(Self {
            value: bytes.len().try_into().ok()?,
            bytes,
            insufficient: false,
        })
    }

    fn wide(src: &[u8], limit: usize, string: bool) -> Option<Self> {
        // Test_ImmGetCompositionString permits a short W string to end on
        // an odd byte. Attribute and clause calls return the entire length.
        let n = src.len().min(limit);
        let value = if string && limit != 0 { n } else { src.len() };
        let mut result = Self::scalar(value)?;
        result.bytes = blocks::copy_bytes(&src[..n])?;
        Some(result)
    }
}

fn query(input: &InputContext, index: u32, wide: bool, limit: usize) -> Option<Query> {
    let block = Locked::new(input.comp_str)?;
    let data = sized(block.bytes(), HEADER_SIZE)?;
    let part = match index {
        GCS_COMPREADSTR | GCS_COMPREADATTR | GCS_COMPREADCLAUSE => READING,
        GCS_COMPSTR | GCS_COMPATTR | GCS_COMPCLAUSE | GCS_CURSORPOS | GCS_DELTASTART => COMPOSING,
        GCS_RESULTREADSTR | GCS_RESULTREADCLAUSE => RESULT_READING,
        GCS_RESULTSTR | GCS_RESULTCLAUSE => RESULT,
        _ => return Query::scalar(0),
    };
    let (string, clause, attrs) = FIELDS[part];
    let text = field(data, HEADER_SIZE, string, 2)?;
    match index {
        GCS_CURSORPOS | GCS_DELTASTART => {
            let at = if index == GCS_CURSORPOS { 52 } else { 56 };
            let offset = le_u32(data, at)? as usize;
            if wide {
                Query::scalar(offset)
            } else {
                let prefix = text.get(..offset * 2)?;
                Query::scalar(blocks::ansi_size(prefix)?)
            }
        }
        GCS_COMPREADATTR | GCS_COMPATTR => {
            let bytes = field(data, HEADER_SIZE, attrs?, 1)?;
            if wide || bytes.is_empty() {
                return Query::wide(bytes, limit, false);
            }
            if bytes.len() != text.len() / 2 {
                return None;
            }
            if limit == 0 {
                return Query::scalar(blocks::ansi_size(text)?);
            }
            Query::converted(map_attributes(text, bytes, true, limit)?)
        }
        GCS_COMPREADCLAUSE | GCS_COMPCLAUSE | GCS_RESULTREADCLAUSE | GCS_RESULTCLAUSE => {
            let bytes = field(data, HEADER_SIZE, clause, 1)?;
            if wide || limit == 0 {
                return Query::wide(bytes, limit, false);
            }
            if bytes.len() % 4 != 0 {
                return None;
            }
            let n = bytes.len().min(limit) & !3;
            Query::converted(map_offsets(text, &bytes[..n], true)?)
        }
        _ if wide => Query::wide(text, limit, true),
        _ if limit == 0 => Query::scalar(blocks::ansi_size(text)?),
        _ => {
            let (bytes, insufficient) = blocks::ansi_prefix(text, limit)?;
            let mut result = Query::converted(bytes)?;
            result.insufficient = insufficient;
            Some(result)
        }
    }
}

pub(super) unsafe fn get(himc: usize, index: u32, buf: *mut u8, len: u32, wide: bool) -> i32 {
    let limit = if buf.is_null() { 0 } else { len as usize };
    let Some(Some(result)) = read_input(himc, |input| query(input, index, wide, limit)) else {
        return IMM_ERROR_GENERAL;
    };
    if !result.bytes.is_empty() {
        if !blocks::accessible(buf, result.bytes.len(), true) {
            return IMM_ERROR_GENERAL;
        }
        ptr::copy_nonoverlapping(result.bytes.as_ptr(), buf, result.bytes.len());
    }
    if result.insufficient {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        0
    } else {
        result.value
    }
}

impl Text {
    fn units(&self) -> usize {
        self.utf16.len() / 2
    }

    fn set_string(&mut self, src: &[u8], wide: bool) -> Option<()> {
        if wide && src.len() % 2 != 0 {
            return None;
        }
        self.utf16 = if wide {
            blocks::copy_bytes(src)?
        } else {
            let mut utf16 = Vec::new();
            for chunk in src.utf8_chunks() {
                let replacement = (!chunk.invalid().is_empty()).then_some(0xfffd);
                for unit in chunk.valid().encode_utf16().chain(replacement) {
                    utf16.try_reserve(2).ok()?;
                    utf16.extend_from_slice(&unit.to_le_bytes());
                }
            }
            utf16
        };
        while self.utf16.ends_with(&[0, 0]) {
            self.utf16.truncate(self.utf16.len() - 2);
        }
        let units = u32::try_from(self.units()).ok()?;
        self.attrs.clear();
        self.attrs.try_reserve_exact(units as usize).ok()?;
        self.attrs.resize(units as usize, 0); // ATTR_INPUT
        self.clauses.clear();
        if units != 0 {
            self.clauses.extend_from_slice(&0u32.to_le_bytes());
            self.clauses.extend_from_slice(&units.to_le_bytes());
        }
        Some(())
    }

    fn clause_offsets(&self, src: &[u8]) -> Option<Vec<usize>> {
        let count = src.len() / 4;
        if count < 2 || src.len() % 4 != 0 || count > self.units() + 1 {
            return None;
        }
        let mut offsets = Vec::new();
        offsets.try_reserve_exact(count).ok()?;
        for at in (0..src.len()).step_by(4) {
            let end = le_u32(src, at)? as usize;
            if end > self.units() || offsets.last().is_some_and(|&prev| end <= prev) {
                return None;
            }
            if end != 0
                && end < self.units()
                && matches!(
                    crate::strings::le_u16(&self.utf16, (end - 1) * 2)?,
                    0xd800..=0xdbff
                )
                && matches!(
                    crate::strings::le_u16(&self.utf16, end * 2)?,
                    0xdc00..=0xdfff
                )
            {
                return None;
            }
            offsets.push(end);
        }
        (offsets[0] == 0 && offsets[count - 1] == self.units()).then_some(offsets)
    }

    fn change_attributes(&mut self, src: &[u8], wide: bool) -> Option<()> {
        let attrs = if wide {
            if src.len() != self.units() {
                return None;
            }
            blocks::copy_bytes(src)?
        } else {
            map_attributes(&self.utf16, src, false, self.units())?
        };
        if attrs.is_empty() || attrs.iter().any(|&v| v > 5) {
            return None;
        }
        // All characters of a clause must have the same attribute.
        for pair in self.clause_offsets(&self.clauses)?.windows(2) {
            let clause = &attrs[pair[0]..pair[1]];
            if clause.windows(2).any(|w| w[0] != w[1]) {
                return None;
            }
        }
        self.attrs = attrs;
        Some(())
    }

    fn change_clauses(&mut self, src: &[u8], wide: bool) -> Option<()> {
        if self.attrs.len() != self.units() || src.len() / 4 > self.units() + 1 {
            return None;
        }
        let clauses = if wide {
            blocks::copy_bytes(src)?
        } else {
            map_offsets(&self.utf16, src, false)?
        };
        let old = self.clause_offsets(&self.clauses)?;
        let new = self.clause_offsets(&clauses)?;
        if old == new {
            return Some(());
        }
        // SCS_CHANGECLAUSE can split, move, or remove one target boundary.
        // Check the common suffix as well so unrelated clauses cannot change.
        let i = old.iter().zip(&new).position(|(a, b)| a != b)?;
        let start = old[i - 1];
        let left = self.attrs[start];
        let target = |attr| matches!(attr, 1 | 3); // TARGET_CONVERTED or TARGET_NOTCONVERTED
        if new.len() == old.len() + 1 {
            if !target(left) || old[i..] != new[i + 1..] {
                return None;
            }
        } else {
            let end = *old.get(i + 1)?;
            let right = self.attrs[old[i]];
            if !target(left) && !target(right) {
                return None;
            }
            if new.len() == old.len() && old[i + 1..] == new[i + 1..] {
                self.attrs[start..new[i]].fill(left);
                self.attrs[new[i]..end].fill(right);
            } else if old.len() == new.len() + 1 && old[i + 1..] == new[i..] {
                self.attrs[start..end].fill(if target(left) { left } else { right });
            } else {
                return None;
            }
        }
        self.clauses = clauses;
        Some(())
    }

    unsafe fn update(&mut self, index: u32, src: *const u8, len: u32, wide: bool) -> Option<()> {
        if src.is_null() {
            return (len == 0).then_some(());
        }
        let len = len as usize;
        if !blocks::accessible(src, len, false) {
            return None;
        }
        let data = std::slice::from_raw_parts(src, len);
        match index {
            SCS_SETSTR => self.set_string(data, wide),
            SCS_CHANGEATTR => self.change_attributes(data, wide),
            SCS_CHANGECLAUSE => self.change_clauses(data, wide),
            _ => None,
        }
    }
}

// INPUTCONTEXT.hPrivate belongs to the Unicode fallback IME. Its first
// BOOL tracks the composition state. Keep the rest of that block intact.
pub(super) fn active(input: &InputContext) -> bool {
    Locked::new(input.private)
        .and_then(|block| le_u32(block.bytes(), 0))
        .is_some_and(|status| status != 0)
}

fn set_composing(input: &InputContext, active: bool) {
    if let Some(mut private) = Locked::new(input.private) {
        let _ = private.write(&(active as BOOL).to_le_bytes());
    }
}

unsafe fn send(hwnd: usize, msg: u32, first: usize, flags: u32) {
    if hwnd != 0 {
        message::SendMessageW(hwnd as HWND, msg, first, flags as isize);
    }
}

pub(super) unsafe fn set(
    himc: usize,
    index: u32,
    comp: *const u8,
    comp_len: u32,
    read: *const u8,
    read_len: u32,
    wide: bool,
) -> BOOL {
    let result = update_input(himc, |input| {
        if !matches!(index, SCS_SETSTR | SCS_CHANGEATTR | SCS_CHANGECLAUSE)
            || (comp.is_null() && read.is_null())
        {
            return None;
        }
        let mut state = Composition::read(input)?;
        let was_active = state.strings[COMPOSING].units() != 0;
        state.strings[COMPOSING].update(index, comp, comp_len, wide)?;
        state.strings[READING].update(index, read, read_len, wide)?;
        let text = &state.strings[COMPOSING];
        let active = text.units() != 0;
        let mut flags = 0;
        if !comp.is_null() {
            flags |= match index {
                SCS_SETSTR => {
                    state.cursor = text.units() as u32;
                    state.delta = 0;
                    GCS_COMPSTR | GCS_COMPCLAUSE | GCS_COMPATTR | GCS_CURSORPOS | GCS_DELTASTART
                }
                SCS_CHANGEATTR => GCS_COMPATTR,
                _ => GCS_COMPCLAUSE,
            };
        }
        if !read.is_null() {
            flags |= match index {
                SCS_SETSTR => GCS_COMPREADSTR | GCS_COMPREADCLAUSE | GCS_COMPREADATTR,
                SCS_CHANGEATTR => GCS_COMPREADATTR,
                _ => GCS_COMPREADCLAUSE,
            };
        }
        let first = crate::strings::le_u16(&text.utf16, 0).unwrap_or(0);
        // Both edits have been validated before touching the guest block.
        state.write(input)?;
        set_composing(input, active);
        Some((input.hwnd, was_active, active, first, flags))
    });
    let Some(Some((hwnd, was_active, active, first, flags))) = result else {
        return FALSE;
    };
    if was_active != active {
        send(hwnd, if active { 0x10d } else { 0x10e }, 0, 0);
    }
    send(hwnd, 0x10f, first as usize, flags);
    TRUE
}

pub(super) unsafe fn complete(himc: usize, cancel: bool) -> BOOL {
    let result = update_input(himc, |input| {
        let mut state = Composition::read(input)?;
        let comp = std::mem::take(&mut state.strings[COMPOSING]);
        let reading = std::mem::take(&mut state.strings[READING]);
        let active = comp.units() != 0;
        let first = crate::strings::le_u16(&comp.utf16, 0).unwrap_or(0);
        let mut flags = 0;
        if !cancel && (active || reading.units() != 0) {
            if active {
                flags |= GCS_RESULTSTR;
            }
            if !comp.clauses.is_empty() {
                flags |= GCS_RESULTCLAUSE;
            }
            if reading.units() != 0 {
                flags |= GCS_RESULTREADSTR;
            }
            if !reading.clauses.is_empty() {
                flags |= GCS_RESULTREADCLAUSE;
            }
            state.strings[RESULT] = comp;
            state.strings[RESULT_READING] = reading;
        }
        state.cursor = 0;
        state.delta = 0;
        state.write(input)?;
        set_composing(input, false);
        Some((input.hwnd, active, first, flags))
    });
    let Some(Some((hwnd, active, first, flags))) = result else {
        return FALSE;
    };
    if flags != 0 {
        send(hwnd, 0x10f, first as usize, flags);
    }
    if active {
        send(hwnd, 0x10e, 0, 0);
    }
    TRUE
}
