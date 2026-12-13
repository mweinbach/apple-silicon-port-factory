// Adapted from Wine 12.0-rc2 dlls/imm32/imm.c and include/immdev.h.
// Copyright 1998 Patrik Stridvall, 2002, 2003, 2007 CodeWeavers, Aric Stewart.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;
use crate::strings::{le_u32, le_u64};

pub(super) const CANDIDATE_INFO_SIZE: usize = 144;
pub(super) const GUIDELINE_SIZE: usize = 28;
const LIST_HEADER: usize = 24; // offsetof(CANDIDATELIST, dwOffset)

// The lock is deliberately short-lived. Never keep a borrowed data slice
// across a guest callback, a reallocation, or the last GlobalUnlock.
pub(super) struct Locked {
    handle: HANDLE,
    data: *mut u8,
    len: usize,
}

impl Locked {
    pub(super) fn new(handle: usize) -> Option<Self> {
        let handle = handle as HANDLE;
        unsafe {
            let data = ImmLockIMCC(handle).cast::<u8>();
            if data.is_null() {
                return None;
            }
            Some(Self {
                handle,
                data,
                len: ImmGetIMCCSize(handle) as usize,
            })
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.data, self.len) }
    }

    pub(super) fn write(&mut self, bytes: &[u8]) -> Option<()> {
        if bytes.len() > self.len {
            return None;
        }
        unsafe { ptr::copy(bytes.as_ptr(), self.data, bytes.len()) };
        Some(())
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        unsafe { ImmUnlockIMCC(self.handle) };
    }
}

pub(super) fn create(size: usize, has_size_field: bool) -> Option<usize> {
    let handle = unsafe { ImmCreateIMCC(size.try_into().ok()?) };
    if handle.is_null() {
        return None;
    }
    if has_size_field {
        let initialized = Locked::new(handle as usize)
            .and_then(|mut block| block.write(&(size as u32).to_le_bytes()));
        if initialized.is_none() {
            unsafe { ImmDestroyIMCC(handle) };
            return None;
        }
    }
    Some(handle as usize)
}

pub(super) fn sized(data: &[u8], header: usize) -> Option<&[u8]> {
    let size = le_u32(data, 0)? as usize;
    if size < header {
        return None;
    }
    data.get(..size)
}

// A length/offset pair. Offsets are always in bytes, even when lengths
// refer to WCHARs. Empty fields need not have a meaningful offset.
pub(super) fn field(data: &[u8], header: usize, at: usize, unit: usize) -> Option<&[u8]> {
    let len = (le_u32(data, at)? as usize).checked_mul(unit)?;
    if len == 0 {
        return Some(&[]);
    }
    let start = le_u32(data, at + 4)? as usize;
    if start < header {
        return None;
    }
    data.get(start..start.checked_add(len)?)
}

pub(super) fn wide_units(data: &[u8]) -> impl Iterator<Item = u16> + Clone + '_ {
    data.chunks_exact(2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

pub(super) fn copy_bytes(src: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(src.len()).ok()?;
    bytes.extend_from_slice(src);
    Some(bytes)
}

fn chars(src: &[u8]) -> impl Iterator<Item = char> + Clone + '_ {
    char::decode_utf16(wide_units(src)).map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
}

pub(super) fn ansi_size(src: &[u8]) -> Option<usize> {
    chars(src).try_fold(0usize, |size, ch| size.checked_add(ch.len_utf8()))
}

// Like WideCharToMultiByte, write complete scalars up to the actual output
// limit. A short caller buffer must not require a full-size temporary.
pub(super) fn ansi_prefix(src: &[u8], limit: usize) -> Option<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    for ch in chars(src) {
        if ch.len_utf8() > limit - bytes.len() {
            return Some((bytes, true));
        }
        bytes.try_reserve(ch.len_utf8()).ok()?;
        bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
    }
    Some((bytes, false))
}

// Keep repeated offsets aliased and scan each distinct source string once.
// Different overlapping offsets must not multiply the work beyond the input
// payload. Sizing queries count UTF-8 bytes without materializing the output.
fn convert_list(source: &[u8], wide: bool, capacity: u32) -> Option<(u32, Vec<u8>)> {
    convert_provider_list(source, true, wide, capacity)
}

pub(super) fn convert_provider_list(
    source: &[u8],
    from_wide: bool,
    wide: bool,
    capacity: u32,
) -> Option<(u32, Vec<u8>)> {
    let list = sized(source, LIST_HEADER)?;
    let count = le_u32(list, 8)? as usize;
    let prefix = LIST_HEADER.checked_add(count.checked_mul(4)?)?;
    if count == 0 || prefix > list.len() {
        return None;
    }
    let emit = capacity != 0;
    let convert = from_wide != wide;
    let mut size = if convert { prefix } else { list.len() };
    if emit && size > capacity as usize {
        return None;
    }
    let mut output = Vec::new();
    if emit && convert {
        output.try_reserve_exact(prefix).ok()?;
        output.extend_from_slice(&list[..prefix]);
    }
    let mut offsets = HashMap::new();
    let mut remaining = list.len() - prefix;
    for i in 0..count {
        let slot = LIST_HEADER + i * 4;
        let offset = le_u32(list, slot)? as usize;
        if offset < prefix { return None; }
        let dest = if let Some(&existing) = offsets.get(&offset) {
            existing
        } else {
            let raw = list.get(offset..)?;
            let (text, terminator) = if from_wide {
                let units = wide_units(raw).take(remaining / 2).position(|u| u == 0)?;
                (&raw[..2 * units], 2)
            } else {
                let bytes = raw.iter().take(remaining).position(|&b| b == 0)?;
                (&raw[..bytes], 1)
            };
            remaining -= text.len() + terminator;
            let dest = u32::try_from(size).ok()?;
            if convert {
                let narrow = if from_wide { "" } else { std::str::from_utf8(text).ok()? };
                let bytes = if wide {
                    narrow.encode_utf16().count().checked_add(1)?.checked_mul(2)?
                } else {
                    ansi_size(text)?.checked_add(1)?
                };
                size = size.checked_add(bytes)?;
                if size > u32::MAX as usize || (emit && size > capacity as usize) {
                    return None;
                }
                if emit {
                    output.try_reserve(bytes).ok()?;
                    if wide {
                        for value in narrow.encode_utf16().chain(std::iter::once(0)) {
                            output.extend_from_slice(&value.to_le_bytes());
                        }
                    } else {
                        for ch in chars(text) {
                            output.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        output.push(0);
                    }
                }
            }
            offsets.try_reserve(1).ok()?;
            offsets.insert(offset, dest);
            dest
        };
        if emit && convert {
            output[slot..slot + 4].copy_from_slice(&dest.to_le_bytes());
        }
    }
    if emit {
        if convert {
            output[..4].copy_from_slice(&(size as u32).to_le_bytes());
        } else {
            output.try_reserve_exact(size).ok()?;
            output.extend_from_slice(list);
        }
    }
    Some((size as u32, output))
}

fn candidate_info(block: &Locked) -> Option<(&[u8], u32)> {
    // In Wine's test_ImmGetCandidateList the IME resizes hCandInfo and
    // appends lists without changing the original dwSize of 144. Bound the
    // child offsets against the actual allocation, not that header value.
    let data = block.bytes();
    sized(data, CANDIDATE_INFO_SIZE)?;
    let count = le_u32(data, 4)?;
    (count <= 32).then_some((data, count))
}

fn list_at(data: &[u8], index: u32) -> Option<&[u8]> {
    let offset = le_u32(data, 8 + 4 * index as usize)? as usize;
    if offset < CANDIDATE_INFO_SIZE {
        return None;
    }
    data.get(offset..)
}

pub(super) unsafe fn accessible(ptr: *const u8, bytes: usize, write: bool) -> bool {
    bytes == 0
        || (!ptr.is_null()
            && bytes <= i32::MAX as usize
            && memory::inaccessible(ptr as usize, bytes, write).is_none()
            && crate::heap::size(ptr.cast_mut().cast()).is_none_or(|size| bytes <= size))
}

unsafe fn copy_exact(buf: *mut u8, len: u32, bytes: &[u8]) -> u32 {
    let Ok(size) = u32::try_from(bytes.len()) else {
        return 0;
    };
    if len == 0 {
        return size;
    }
    if len < size || !accessible(buf, bytes.len(), true) {
        return 0;
    }
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    size
}

pub(super) unsafe fn candidate_list(
    himc: usize,
    index: u32,
    buf: *mut u8,
    len: u32,
    wide: bool,
) -> u32 {
    let result = read_input(himc, |input| {
        let block = Locked::new(input.cand_info)?;
        let (data, count) = candidate_info(&block)?;
        if index >= count {
            return None;
        }
        convert_list(list_at(data, index)?, wide, len)
    });
    match result {
        Some(Some((size, _))) if len == 0 => size,
        Some(Some((_, bytes))) => copy_exact(buf, len, &bytes),
        _ => 0,
    }
}

pub(super) unsafe fn candidate_count(himc: usize, out: *mut u32, wide: bool) -> u32 {
    if !accessible(out.cast(), 4, true) {
        return 0;
    }
    let result = read_input(himc, |input| {
        let block = Locked::new(input.cand_info)?;
        let (data, count) = candidate_info(&block)?;
        let mut bytes = le_u32(data, 0)?;
        if !wide {
            bytes = CANDIDATE_INFO_SIZE as u32;
            for i in 0..count {
                // An empty slot still contributes sizeof(CANDIDATELIST) on Windows.
                let size = if le_u32(data, 8 + 4 * i as usize)? == 0 {
                    28
                } else {
                    convert_list(list_at(data, i)?, false, 0)?.0
                };
                bytes = bytes.checked_add(size)?;
            }
        }
        Some((count, bytes))
    });
    let Some(Some((count, bytes))) = result else {
        return 0;
    };
    out.write_unaligned(count);
    bytes
}

pub(super) unsafe fn guideline(himc: usize, index: u32, buf: *mut u8, len: u32, wide: bool) -> u32 {
    // GGL_STRING is counted in bytes excluding a terminator. Unlike a
    // composition string, GGL_PRIVATE may contain a reverse candidate list.
    let result = read_input(himc, |input| {
        let block = Locked::new(input.guideline)?;
        let data = sized(block.bytes(), GUIDELINE_SIZE)?;
        let field = match index {
            1 | 2 => return Some((le_u32(data, index as usize * 4)?, Vec::new())),
            3 => field(data, GUIDELINE_SIZE, 12, 2)?,
            4 => {
                let private = field(data, GUIDELINE_SIZE, 20, 1)?;
                if !wide && le_u32(data, 8)? == 0x29 {
                    return convert_list(private, false, len);
                }
                private
            }
            _ => return None,
        };
        let ansi = index == 3 && !wide;
        let size = if ansi { ansi_size(field)? } else { field.len() };
        let size = u32::try_from(size).ok()?;
        if len == 0 {
            return Some((size, Vec::new()));
        }
        if size > len || !accessible(buf, size as usize, true) {
            return None;
        }
        let bytes = if ansi {
            ansi_prefix(field, size as usize)?.0
        } else {
            copy_bytes(field)?
        };
        Some((size, bytes))
    });
    match result {
        Some(Some((size, bytes))) if bytes.is_empty() => size,
        Some(Some((_, bytes))) => copy_exact(buf, len, &bytes),
        _ => 0,
    }
}

// Win64 TRANSMSG has four bytes of padding before its two pointer-width
// parameters. Consume one message before dispatch to preserve reentrancy.
pub(super) fn pop_message(input: &mut InputContext) -> Option<(u32, usize, isize)> {
    const STRIDE: usize = 24;
    let block = Locked::new(input.messages)?;
    let size = (input.message_count as usize).checked_mul(STRIDE)?;
    let data = block.bytes().get(..size)?;
    let message = (
        le_u32(data, 0)?,
        le_u64(data, 8)? as usize,
        le_u64(data, 16)? as isize,
    );
    unsafe { ptr::copy(block.data.add(STRIDE), block.data, size - STRIDE) };
    input.message_count -= 1;
    Some(message)
}
