//! Local WinBER codec. The format language follows Microsoft's winber.h
//! ber_printf and ber_scanf contracts. The supported options, types, and
//! native framing fixture were checked against Wine 12.0-rc2
//! dlls/wldap32/ber.c and dlls/wldap32/tests/ber.c.
//! Copyright 2005 Hans Leidekker, 2021 Hans Leidekker for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::{
    alloc_berval, alloc_heap_bytes, alloc_values, ber_decode_int, ber_decode_one, ber_int_bytes,
    ber_push_len, berval_bytes, free_values, BerVal, MAX_BER_LEN, TAG_BOOLEAN, TAG_ENUMERATED,
    TAG_INTEGER, TAG_OCTET_STRING, TAG_SEQUENCE, TAG_SET,
};
use crate::va::VaList;
use std::collections::BTreeMap;
use std::ptr;
use std::sync::{Arc, Mutex};

pub(super) const ERROR: u32 = u32::MAX;

// BerElement is opaque. All three kinds are allocated and destroyed here;
// guest BERVAL data is copied on entry and never freed as part of the input.
pub(super) enum Element {
    Attributes {
        entry: usize,
        generation: usize,
        index: usize,
    },
    Encoder(Encoder),
    Decoder(Decoder),
}

// No guest-provided address is a Rust pointer. Retain the element during
// a call and serialize updates to its cursor, without holding the registry
// lock during decoding or allocation.
static ELEMENTS: Mutex<BTreeMap<usize, Arc<Mutex<Element>>>> = Mutex::new(BTreeMap::new());

impl Element {
    pub(super) fn into_handle(self) -> usize {
        let id = super::fresh_handle();
        ELEMENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(Mutex::new(self)));
        id
    }

    pub(super) fn with<T>(handle: usize, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        let owner = ELEMENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)?
            .clone();
        let mut element = owner.lock().unwrap_or_else(|e| e.into_inner());
        Some(f(&mut element))
    }

    pub(super) fn free(handle: usize) {
        ELEMENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle);
    }

    pub(super) fn decode(handle: usize, f: impl FnOnce(&mut Decoder) -> u32) -> u32 {
        Self::with(handle, |element| match element {
            Self::Decoder(decoder) => f(decoder),
            _ => ERROR,
        })
        .unwrap_or(ERROR)
    }

    pub(super) unsafe fn flatten(&self) -> *mut BerVal {
        match self {
            Self::Encoder(enc) if enc.frames.is_empty() && enc.tag.is_none() => {
                alloc_berval(&enc.bytes)
            }
            Self::Decoder(dec) => alloc_berval(&dec.bytes),
            _ => ptr::null_mut(),
        }
    }
}

fn save_frames(frames: &[(u8, usize)]) -> Option<Vec<(u8, usize)>> {
    let mut saved = Vec::new();
    saved.try_reserve_exact(frames.len()).ok()?;
    saved.extend_from_slice(frames);
    Some(saved)
}

#[derive(Default)]
pub(super) struct Encoder {
    bytes: Vec<u8>,
    // A frame holds the matching closer and the four-byte length offset.
    frames: Vec<(u8, usize)>,
    tag: Option<u32>,
}

impl Encoder {
    fn reserve(&mut self, additional: usize) -> Option<()> {
        if self.bytes.len().checked_add(additional)? > MAX_BER_LEN {
            return None;
        }
        self.bytes.try_reserve(additional).ok()
    }

    fn write_tag(&mut self, default: u8) -> Option<()> {
        let tag = self.tag.take().unwrap_or(default as u32);
        let raw = tag.to_be_bytes();
        let bytes = &raw[(tag.leading_zeros() as usize / 8).min(3)..];
        // A high-tag-number identifier must be complete and self-delimiting.
        if (bytes[0] & 0x1f == 0x1f) != (bytes.len() > 1)
            || (bytes.len() > 1
                && (bytes.last()? & 0x80 != 0
                    || bytes[1..bytes.len() - 1].iter().any(|b| b & 0x80 == 0)))
        {
            return None;
        }
        self.reserve(bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        Some(())
    }

    fn primitive(&mut self, tag: u8, value: &[u8]) -> Option<()> {
        self.write_tag(tag)?;
        let len = value.len();
        let extra = if len < 128 {
            0
        } else {
            (usize::BITS - len.leading_zeros()).div_ceil(8) as usize
        };
        self.reserve(1 + extra + len)?;
        ber_push_len(&mut self.bytes, len);
        self.bytes.extend_from_slice(value);
        Some(())
    }

    fn begin(&mut self, op: u8) -> Option<()> {
        let (tag, closer) = if op == b'{' {
            (TAG_SEQUENCE, b'}')
        } else {
            (TAG_SET, b']')
        };
        self.write_tag(tag)?;
        // WinLDAP reserves a four-byte definite length for constructed forms.
        // Keep the parent offset stable while appending children across calls.
        self.reserve(5)?;
        if self.frames.len() >= MAX_BER_LEN / std::mem::size_of::<(u8, usize)>() {
            return None;
        }
        self.frames.try_reserve(1).ok()?;
        self.bytes.push(0x84);
        self.frames.push((closer, self.bytes.len()));
        self.bytes.extend_from_slice(&[0; 4]);
        Some(())
    }

    fn end(&mut self, op: u8) -> Option<()> {
        let (closer, offset) = self.frames.pop()?;
        if self.tag.is_some() || closer != op {
            return None;
        }
        let length = (self.bytes.len() - offset - 4) as u32;
        self.bytes[offset..offset + 4].copy_from_slice(&length.to_be_bytes());
        Some(())
    }

    fn integer(&mut self, op: u8, value: i32) -> Option<()> {
        let tag = if op == b'i' {
            TAG_INTEGER
        } else {
            TAG_ENUMERATED
        };
        // Wine's native {i} regression records -1 as four bytes rather
        // than the single 0xff produced by its own liblber DER backend.
        if value < 0 {
            self.primitive(tag, &value.to_be_bytes())
        } else {
            self.primitive(tag, &ber_int_bytes(value as i64))
        }
    }

    unsafe fn octets(&mut self, src: *const u8, len: usize) -> Option<()> {
        if len == 0 {
            return self.primitive(TAG_OCTET_STRING, &[]);
        }
        if src.is_null() || len > MAX_BER_LEN {
            return None;
        }
        self.primitive(TAG_OCTET_STRING, super::guest_bytes(src, len)?)
    }

    unsafe fn string(&mut self, src: *const u8) -> Option<()> {
        // The runtime's ANSI code page is UTF-8.
        let data = super::guest_cstr(src)?;
        let text = String::from_utf8_lossy(data);
        self.primitive(TAG_OCTET_STRING, text.as_bytes())
    }

    unsafe fn bit_string(&mut self, src: *const u8, bit_count: u32) -> Option<()> {
        let len = (bit_count as usize).div_ceil(8);
        if len >= MAX_BER_LEN || (len != 0 && src.is_null()) {
            return None;
        }
        let source = super::guest_bytes(src, len)?;
        let mut data = Vec::new();
        data.try_reserve_exact(1 + len).ok()?;
        let unused = (len * 8 - bit_count as usize) as u8;
        data.push(unused);
        if len != 0 {
            data.extend_from_slice(source);
            data[len] &= 0xff << unused;
        }
        self.primitive(0x03, &data)
    }

    unsafe fn strings(&mut self, op: u8, list: *const *const u8) -> Option<()> {
        if list.is_null() || self.tag.is_some() {
            return None;
        }
        let count = super::terminated_len(list, MAX_BER_LEN, |p| p.is_null())?;
        for i in 0..count {
            let item = list.wrapping_add(i).read_unaligned();
            if op == b'V' {
                self.primitive(TAG_OCTET_STRING, berval_bytes(item.cast())?)?;
            } else {
                self.string(item)?;
            }
        }
        Some(())
    }

    unsafe fn append(&mut self, fmt: &[u8], mut args: VaList) -> Option<()> {
        for &op in fmt {
            match op {
                b't' => self.tag = Some(args.next_u64() as u32),
                b'{' | b'[' => self.begin(op)?,
                b'}' | b']' => self.end(op)?,
                b'b' => {
                    self.primitive(TAG_BOOLEAN, &[if args.next_i32() == 0 { 0 } else { 0xff }])?
                }
                b'e' | b'i' => self.integer(op, args.next_i32())?,
                b'n' => self.primitive(0x05, &[])?,
                b's' => self.string(args.next_ptr())?,
                b'o' => self.octets(args.next_ptr(), args.next_u64() as u32 as usize)?,
                b'v' | b'V' => self.strings(op, args.next_ptr())?,
                b'X' => self.bit_string(args.next_ptr(), args.next_u64() as u32)?,
                _ => return None,
            }
        }
        Some(())
    }

    unsafe fn write(&mut self, fmt: &[u8], args: VaList) -> Option<()> {
        let start = self.bytes.len();
        let frames = save_frames(&self.frames)?;
        let tag = self.tag;
        if self.append(fmt, args).is_none() {
            self.bytes.truncate(start);
            // A closing delimiter may have patched an earlier call's header.
            for &(_, offset) in &frames {
                self.bytes[offset..offset + 4].fill(0);
            }
            self.frames = frames;
            self.tag = tag;
            return None;
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
struct Field {
    tag: u32,
    constructed: bool,
    start: usize,
    end: usize,
}

impl Field {
    fn read(data: &[u8], pos: usize, limit: usize) -> Option<Self> {
        let bytes = data.get(pos..limit)?;
        let first = *bytes.first()?;
        let mut tag = first as u32;
        if first & 0x1f == 0x1f {
            // WinBER exposes the identifier octets packed into a 32-bit tag.
            for i in 1..=3 {
                let b = *bytes.get(i)?;
                tag = (tag << 8) | b as u32;
                if b & 0x80 == 0 {
                    break;
                }
                if i == 3 {
                    return None;
                }
            }
        }
        let (item, rest) = ber_decode_one(bytes).ok()?;
        let end = limit - rest.len();
        Some(Self {
            tag,
            constructed: first & 0x20 != 0,
            start: end - item.val.len(),
            end,
        })
    }

    fn contents(self, bytes: &[u8]) -> &[u8] {
        &bytes[self.start..self.end]
    }

    unsafe fn publish(self, len: *mut u32) -> u32 {
        len.write_unaligned((self.end - self.start) as u32);
        self.tag
    }
}

pub(super) struct Decoder {
    bytes: Vec<u8>,
    pos: usize,
    // Only scanf's braces push frames. Element iteration uses end cookies.
    frames: Vec<(u8, usize)>,
}

impl Decoder {
    pub(super) unsafe fn init(value: *const BerVal) -> Option<Self> {
        let input = berval_bytes(value)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(input.len()).ok()?;
        bytes.extend_from_slice(input);
        Some(Self {
            bytes,
            pos: 0,
            frames: Vec::new(),
        })
    }

    fn limit(&self) -> usize {
        self.frames.last().map_or(self.bytes.len(), |&(_, end)| end)
    }

    fn current(&self) -> Option<Field> {
        Field::read(&self.bytes, self.pos, self.limit())
    }

    pub(super) unsafe fn tag(&mut self, len: *mut u32, skip: bool) -> u32 {
        if !super::guest_span(len, 1, true) {
            return ERROR;
        }
        let Some(field) = self.current() else {
            return ERROR;
        };
        if skip {
            self.pos = field.start;
        }
        field.publish(len)
    }

    pub(super) unsafe fn first(&mut self, len: *mut u32, cookie: *mut *mut u8) -> u32 {
        if len.is_null()
            || cookie.is_null()
            || super::results::check_slots(&[
                super::results::slot(len),
                super::results::slot(cookie),
            ])
            .is_err()
        {
            return ERROR;
        }
        cookie.write_unaligned(ptr::null_mut());
        let Some(parent) = self.current().filter(|v| v.constructed) else {
            return ERROR;
        };
        let end = self.bytes.as_mut_ptr().add(parent.end);
        if parent.start == parent.end {
            self.pos = parent.end;
            len.write_unaligned(0);
            cookie.write_unaligned(end);
            return ERROR;
        }
        let Some(child) = Field::read(&self.bytes, parent.start, parent.end) else {
            return ERROR;
        };
        self.pos = parent.start;
        cookie.write_unaligned(end);
        child.publish(len)
    }

    pub(super) unsafe fn next(&self, len: *mut u32, cookie: *const u8) -> u32 {
        // Treat the opaque cookie as an address inside our immutable copy.
        // A stale or foreign value must never be dereferenced.
        let Some(end) = (cookie as usize).checked_sub(self.bytes.as_ptr() as usize) else {
            return ERROR;
        };
        if !super::guest_span(len, 1, true) || end > self.limit() || self.pos >= end {
            return ERROR;
        }
        match Field::read(&self.bytes, self.pos, end) {
            Some(field) => field.publish(len),
            None => ERROR,
        }
    }
}

// Stage guest writes until the whole scan succeeds. On error, roll back the
// cursor and free every uncommitted allocation using its matching destructor.
enum Output {
    Number(*mut u32, u32),
    Buffer(*mut *mut u8, *mut u8),
    Vector(*mut *mut *mut u8, *mut *mut u8),
}

#[derive(Default)]
struct Pending(Vec<Output>);

impl Drop for Pending {
    fn drop(&mut self) {
        for item in self.0.drain(..) {
            unsafe {
                match item {
                    Output::Number(..) => {}
                    Output::Buffer(_, p) => {
                        crate::heap::free(p.cast());
                    }
                    Output::Vector(_, p) => free_values(p),
                }
            }
        }
    }
}

impl Pending {
    unsafe fn number(&mut self, dst: *mut u32, value: u32) -> Option<()> {
        if !super::guest_span(dst, 1, true) {
            return None;
        }
        self.0.push(Output::Number(dst, value));
        Some(())
    }

    unsafe fn buffer(&mut self, dst: *mut *mut u8, bytes: &[u8], binary: bool) -> Option<()> {
        if !super::guest_span(dst, 1, true) {
            return None;
        }
        let copy = if binary {
            alloc_berval(bytes).cast()
        } else {
            alloc_heap_bytes(bytes)
        };
        if copy.is_null() {
            return None;
        }
        self.0.push(Output::Buffer(dst, copy));
        Some(())
    }

    unsafe fn vector(&mut self, dst: *mut *mut *mut u8, bytes: &[u8], binary: bool) -> Option<()> {
        if !super::guest_span(dst, 1, true) {
            return None;
        }
        let mut values = Vec::new();
        let mut pos = 0;
        let mut budget = MAX_BER_LEN - std::mem::size_of::<usize>();
        let overhead = std::mem::size_of::<&[u8]>()
            + std::mem::size_of::<usize>()
            + usize::from(binary) * std::mem::size_of::<BerVal>()
            + 1;
        while pos < bytes.len() {
            let item = Field::read(bytes, pos, bytes.len())?;
            let value = item.contents(bytes);
            if item.constructed || (!binary && value.contains(&0)) {
                return None;
            }
            pos = item.end;
            // Charge the host slice, guest pointer, optional BERVAL, payload
            // and terminator even for a sequence of empty OCTET STRINGs.
            budget = budget.checked_sub(overhead + value.len())?;
            values.try_reserve(1).ok()?;
            values.push(value);
        }
        let result = if values.is_empty() {
            // In contrast to ldap_explode_dn(""), WinBER returns a null vector.
            ptr::null_mut()
        } else {
            let list = alloc_values(values.into_iter(), |item| {
                if binary {
                    alloc_berval(item).cast::<u8>()
                } else {
                    alloc_heap_bytes(item)
                }
            });
            if list.is_null() {
                return None;
            }
            list
        };
        self.0.push(Output::Vector(dst, result));
        Some(())
    }

    // A later write must not clobber an owned pointer. It would leave the
    // original allocation unreachable or hand back a corrupt pointer. Plain
    // numeric destinations may be reused, as with conventional scanf.
    fn valid_destinations(&self) -> Option<()> {
        if self.0.len() < 2 || self.0.iter().all(|item| matches!(item, Output::Number(..))) {
            return Some(());
        }
        let mut spans = Vec::new();
        spans.try_reserve_exact(self.0.len()).ok()?;
        for output in &self.0 {
            let ((addr, width), owned) = match *output {
                Output::Number(dst, _) => (super::results::slot(dst), false),
                Output::Buffer(dst, _) => (super::results::slot(dst), true),
                Output::Vector(dst, _) => (super::results::slot(dst), true),
            };
            spans.push((addr, addr.checked_add(width)?, owned));
        }
        spans.sort_unstable_by_key(|s| s.0);
        let mut owned_end = 0;
        let mut end = 0;
        for (addr, next, owned) in spans {
            if addr < owned_end || (owned && addr < end) {
                return None;
            }
            if owned {
                owned_end = next;
            }
            end = end.max(next);
        }
        Some(())
    }

    unsafe fn commit(mut self) {
        for item in self.0.drain(..) {
            match item {
                Output::Number(dst, n) => dst.write_unaligned(n),
                Output::Buffer(dst, p) => dst.write_unaligned(p),
                Output::Vector(dst, p) => dst.write_unaligned(p),
            }
        }
    }
}

impl Decoder {
    unsafe fn scan_vector(
        &mut self,
        out: &mut Pending,
        dst: *mut *mut *mut u8,
        binary: bool,
    ) -> Option<()> {
        // A standalone v/V consumes a sequence. Inside an explicitly opened
        // sequence, v/V may instead describe the remaining string children.
        let (start, end) = if !self.frames.is_empty()
            && (self.pos == self.limit() || !self.current()?.constructed)
        {
            (self.pos, self.limit())
        } else {
            let sequence = self.current()?;
            (sequence.start, sequence.end)
        };
        out.vector(dst, &self.bytes[start..end], binary)?;
        self.pos = end;
        Some(())
    }

    unsafe fn decode(&mut self, fmt: &[u8], mut args: VaList, out: &mut Pending) -> Option<()> {
        for &op in fmt {
            // A bit string produces two outputs, all other formats at most one.
            out.0.try_reserve(2).ok()?;
            match op {
                b'}' | b']' => {
                    let (closer, end) = self.frames.pop()?;
                    if closer != op || self.pos != end {
                        return None;
                    }
                    continue;
                }
                b'v' | b'V' => {
                    self.scan_vector(out, args.next_ptr(), op == b'V')?;
                    continue;
                }
                _ => {}
            }
            let field = self.current()?;
            let value = field.contents(&self.bytes);
            match op {
                b't' => {
                    out.number(args.next_ptr(), field.tag)?;
                    continue;
                }
                b'{' | b'[' if field.constructed => {
                    let closer = if op == b'{' { b'}' } else { b']' };
                    if self.frames.len() >= MAX_BER_LEN / std::mem::size_of::<(u8, usize)>() {
                        return None;
                    }
                    self.frames.try_reserve(1).ok()?;
                    self.frames.push((closer, field.end));
                    self.pos = field.start;
                    continue;
                }
                b'x' => {}
                b'n' if value.is_empty() => {}
                _ if field.constructed => return None,
                b'b' if value.len() == 1 => {
                    out.number(args.next_ptr(), u32::from(value[0] != 0))?
                }
                b'i' | b'e' => {
                    let number = i32::try_from(ber_decode_int(value).ok()?).ok()?;
                    out.number(args.next_ptr(), number as u32)?;
                }
                b'a' if !value.contains(&0) => out.buffer(args.next_ptr(), value, false)?,
                b'O' => out.buffer(args.next_ptr(), value, true)?,
                b'B' => {
                    let (&unused, payload) = value.split_first()?;
                    if unused > 7 {
                        return None;
                    }
                    let bits = (payload.len() as u32 * 8).checked_sub(unused as u32)?;
                    out.buffer(args.next_ptr(), payload, false)?;
                    out.number(args.next_ptr(), bits)?;
                }
                _ => return None,
            }
            self.pos = field.end;
        }
        Some(())
    }

    unsafe fn read(&mut self, fmt: &[u8], args: VaList) -> Option<()> {
        let start = self.pos;
        let frames = save_frames(&self.frames)?;
        let mut out = Pending::default();
        if self.decode(fmt, args, &mut out).is_none() || out.valid_destinations().is_none() {
            self.pos = start;
            self.frames = frames;
            return None;
        }
        out.commit();
        Some(())
    }
}

pub(super) unsafe fn format(slots: *const u64, encode: bool) -> i32 {
    if !super::guest_span(slots, 2, false) {
        return -1;
    }
    let mut args = VaList::new(slots.cast());
    let id = args.next_u64() as usize;
    let Some(fmt) = super::guest_cstr(args.next_ptr()) else {
        return -1;
    };
    let mut count = 2;
    for &op in fmt {
        count += match (encode, op) {
            (true, b'o' | b'X') | (false, b'B') => 2,
            (_, b't' | b'b' | b'e' | b'i' | b'v' | b'V') | (true, b's') | (false, b'a' | b'O') => 1,
            (_, b'{' | b'}' | b'[' | b']' | b'n') | (false, b'x') => 0,
            _ => return -1,
        };
    }
    // Bound staged outputs as well as the varargs array. A repeated 't'
    // produces a destination on each scan without consuming an input byte.
    if count > MAX_BER_LEN / std::mem::size_of::<Output>()
        || !super::guest_span(slots, count, false)
    {
        return -1;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        // va::win64_varargs_thunk supplies the guest stack window, or
        // precisely twelve qwords when called directly by host code.
        let (start, end) = crate::incoming_rsp();
        let limit = if start == slots as u64 {
            (end.saturating_sub(start) / 8) as usize
        } else {
            12
        };
        if count > limit {
            return -1;
        }
    }
    let result = Element::with(id, |element| match (element, encode) {
        (Element::Encoder(writer), true) => writer.write(fmt, args),
        (Element::Decoder(reader), false) => reader.read(fmt, args),
        _ => None,
    });
    if result.flatten().is_some() {
        0
    } else {
        -1
    }
}
