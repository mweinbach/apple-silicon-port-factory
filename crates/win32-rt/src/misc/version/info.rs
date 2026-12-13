//! Caller-owned Win64 resource blocks. See Wine 12.0-rc2
//! dlls/kernelbase/version.c and dlls/version/tests/info.c, copyright
//! Marcus Meissner (1996, 1997), David Cuthbert (1997), Ulrich Weigand
//! (1999), Paul Vriens (2005), Stefan Leichter (2004), Akihiro Sagawa
//! (2017). Adapted portions LGPL-2.1-or-later.

use super::*;
use crate::kernel32::memory;
use std::ops::Range;

const SIGNATURE: &[u8; 4] = b"FE2X";

/// Build a packed ANSI pool so the guest's UTF-8 ACP never overwrites
/// an adjacent value. Iterative traversal also bounds the native stack
/// independently of the depth of a file-supplied tree.
fn strings(block: &[u8], target: Option<usize>) -> (Vec<u8>, Option<Range<usize>>) {
    let mut bytes = Vec::new();
    let mut selected = None;
    let mut stack = vec![(0usize, block.len())];
    while let Some((off, end)) = stack.pop() {
        let Some(node) = parse_node(block, off, end) else {
            continue;
        };
        if node.is_string && node.value_len_raw > 0 {
            let value = &block[node.value_off..node.value_off + 2 * node.value_len_raw];
            let units = value
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            let start = bytes.len();
            let mut scratch = [0u8; 4];
            for scalar in char::decode_utf16(units) {
                let text = scalar
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
                    .encode_utf8(&mut scratch);
                bytes.extend_from_slice(text.as_bytes());
            }
            if target == Some(node.value_off) {
                selected = Some(start..bytes.len());
                break;
            }
        }
        let next = align4(node.end_off);
        if next + 6 <= end {
            stack.push((next, end));
        }
        if node.children_off + 6 <= node.end_off {
            stack.push((node.children_off, node.end_off));
        }
    }
    (bytes, selected)
}

/// Return the Windows double-sized resource plus four-byte signature.
/// Very long non-ASCII values can require more space in a UTF-8 guest.
/// Only publish the signature when all converted values fit. A caller
/// requesting just the raw resource must never receive a dangling slot.
pub(super) fn populate_ansi_pool(dst: &mut [u8], raw_len: usize) -> usize {
    let (raw, tail) = dst.split_at_mut(raw_len);
    let (pool, _) = strings(raw, None);
    let total = raw_len + SIGNATURE.len() + raw_len.max(pool.len());
    if tail.len() >= SIGNATURE.len() + pool.len() {
        tail[..SIGNATURE.len()].copy_from_slice(SIGNATURE);
        tail[SIGNATURE.len()..SIGNATURE.len() + pool.len()].copy_from_slice(&pool);
    }
    total
}

unsafe fn read(address: *const u8, dst: &mut [u8]) -> Result<(), u32> {
    if !memory::guest_io_accessible(address as usize, dst.len(), false)
        || memory::read_guest_io_bytes(address, dst).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(())
}

unsafe fn write(address: *mut u8, bytes: &[u8]) -> Result<(), u32> {
    if !memory::guest_io_accessible(address as usize, bytes.len(), true)
        || memory::write_guest_io_bytes(address, bytes).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(())
}

fn decode(address: usize, wide: bool) -> Result<String, u32> {
    if address == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    memory::read_terminated_text(address, wide, if wide { 32768 } else { 3 * 32768 })
}

pub(super) unsafe fn language(lang: u32, dst: *mut u8, wide: bool, cap: u32) -> u32 {
    use crate::kernel32::string::{GetLocaleInfoA, GetLocaleInfoW};
    if (cap != 0 && dst.is_null()) || cap > i32::MAX as u32 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let lookup = |p: *mut u8, n| {
        if wide {
            GetLocaleInfoW(lang & 0xffff, LOCALE_SENGLANGUAGE, p.cast(), n)
        } else {
            GetLocaleInfoA(lang & 0xffff, LOCALE_SENGLANGUAGE, p, n)
        }
    };
    let needed = lookup(std::ptr::null_mut(), 0);
    if needed <= 0 || cap == 0 {
        return needed as u32;
    }
    if cap < needed as u32 {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    // Stage both encodings. A logically writable guest page can share a
    // read-only host mapping with its neighbor and require a write alias.
    let mut tmp = vec![0u16; needed as usize];
    let written = lookup(tmp.as_mut_ptr().cast(), needed);
    if written <= 0 {
        return 0;
    }
    let len = written as usize * if wide { 2 } else { 1 };
    let output = std::slice::from_raw_parts(tmp.as_ptr().cast::<u8>(), len);
    if let Err(code) = write(dst, output) {
        crate::teb::set_last_error(code);
        return 0;
    }
    written as u32
}

type Directory = (*mut u8, *mut u32);

struct PreparedDir {
    dst: *mut u8,
    size: *mut u32,
    bytes: Vec<u8>,
    needed: u32,
    status: u32,
}

unsafe fn prepare_directory(
    output: Directory,
    text: &str,
    wide: bool,
) -> Result<Option<PreparedDir>, u32> {
    let (dst, size) = output;
    if dst.is_null() || size.is_null() {
        return Ok(None);
    }
    let mut cap = [0; 4];
    read(size.cast(), &mut cap)?;
    let cap = u32::from_le_bytes(cap);
    let mut bytes = if wide {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        text.as_bytes().to_vec()
    };
    let stride = if wide { 2 } else { 1 };
    let needed = (bytes.len() / stride + 1) as u32;
    let used = cap.min(needed) as usize * stride;
    if !memory::guest_io_accessible(size as usize, 4, true)
        || (used != 0 && !memory::guest_io_accessible(dst as usize, used, true))
    {
        return Err(err::ERROR_NOACCESS);
    }
    bytes.resize(used, 0);
    if used != 0 {
        bytes[used - stride..].fill(0);
    }
    Ok(Some(PreparedDir {
        dst,
        size,
        bytes,
        needed,
        status: if cap < needed { VFF_BUFFTOOSMALL } else { 0 },
    }))
}

pub(super) unsafe fn find_file(
    flags: u32,
    wide: bool,
    filename: usize,
    app_dir: usize,
    current: Directory,
    dest: Directory,
) -> u32 {
    let name = |p| (p != 0).then(|| decode(p, wide)).transpose();
    let find = || -> Result<u32, u32> {
        let file = name(filename)?;
        let app = name(app_dir)?;
        let (cur, dir, mut status) =
            version_directories(flags, file.as_deref(), app.as_deref(), !wide);
        // Snapshot both capacities and check both outputs before writing.
        let dest = prepare_directory(dest, &dir, wide)?;
        let current = prepare_directory(current, &cur, wide)?;
        for output in [dest, current].into_iter().flatten() {
            if !output.bytes.is_empty() {
                write(output.dst, &output.bytes)?;
            }
            write(output.size.cast(), &output.needed.to_le_bytes())?;
            status |= output.status;
        }
        Ok(status)
    };
    match find() {
        Ok(status) => status,
        Err(code) => {
            crate::teb::set_last_error(code);
            VFF_BUFFTOOSMALL
        }
    }
}

fn prepare(file: usize, wide: bool, flags: u32, cap: usize) -> Result<(Vec<u8>, u32), u32> {
    let name = decode(file, wide)?;
    let mut raw = load_version(&name, flags)?;
    let n = raw.len();
    // wLength is a WORD. Neither the guest capacity nor a PE section's
    // advertised length controls the allocation. The upper bound is three
    // bytes per UTF-16 code unit, including replacement characters.
    let maximum = n + SIGNATURE.len() + 3 * (n / 2);
    raw.resize(n.max(cap.min(maximum)), 0);
    let total = populate_ansi_pool(&mut raw, n);
    raw.truncate(cap.min(total));
    Ok((raw, total as u32))
}

pub(super) unsafe fn size(file: usize, wide: bool, flags: u32, handle: *mut u32) -> u32 {
    if !handle.is_null() && write(handle.cast(), &0u32.to_le_bytes()).is_err() {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    match prepare(file, wide, flags, 0) {
        Ok((_, total)) => {
            crate::teb::set_last_error(0);
            total
        }
        Err(code) => {
            crate::teb::set_last_error(code);
            0
        }
    }
}

pub(super) unsafe fn fill(file: usize, wide: bool, flags: u32, len: u32, data: *mut u8) -> BOOL {
    if data.is_null() || len == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    }
    match prepare(file, wide, flags, len as usize).and_then(|(bytes, _)| write(data, &bytes)) {
        Ok(()) => {
            crate::teb::set_last_error(0);
            TRUE
        }
        Err(code) => {
            crate::teb::set_last_error(code);
            FALSE
        }
    }
}

unsafe fn find(block: *const u8, sub: usize, wide: bool) -> Result<(usize, u32), u32> {
    let missing = ERROR_RESOURCE_TYPE_NOT_FOUND;
    if block.is_null() {
        return Err(missing);
    }
    let mut size = [0u8; 2];
    read(block, &mut size)?;
    let n = u16::from_le_bytes(size) as usize;
    if n < 6 {
        return Err(missing);
    }
    let mut raw = vec![0u8; n];
    read(block, &mut raw)?;
    if raw[..2] != size {
        return Err(missing);
    }
    let path = if sub == 0 {
        String::new()
    } else {
        decode(sub, wide)?
    };
    let (off, length, is_text) = query_ver_node(&raw, &path).ok_or(missing)?;
    if wide || !is_text || length == 0 {
        return Ok((off, length as u32));
    }

    // The ANSI storage follows wLength exactly. Never probe arbitrary
    // padding for a magic DWORD or scan unbounded memory for a terminator.
    let mut marker = [0; 4];
    read(block.wrapping_add(n), &mut marker)?;
    if marker != *SIGNATURE {
        return Err(missing);
    }
    let (pool, range) = strings(&raw, Some(off));
    let range = range.ok_or(missing)?;
    let position = n + SIGNATURE.len() + range.start;
    let mut value = vec![0u8; range.len()];
    read(block.wrapping_add(position), &mut value)?;
    if value != pool[range] {
        return Err(missing);
    }
    Ok((position, value.len() as u32))
}

pub(super) unsafe fn query(
    block: *const u8,
    sub: usize,
    wide: bool,
    out: *mut *mut u8,
    length: *mut u32,
) -> BOOL {
    if (!out.is_null() && !memory::guest_io_accessible(out as usize, 8, true))
        || (!length.is_null() && !memory::guest_io_accessible(length as usize, 4, true))
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    // Resolve before writing either caller field, including when a field
    // overlaps the query string. Missing keys leave the pointer untouched.
    let value = find(block, sub, wide);
    let result = (|| {
        if !length.is_null() {
            let len = value.as_ref().map_or(0, |(_, len)| *len);
            write(length.cast(), &len.to_le_bytes())?;
        }
        let (offset, _) = value?;
        if !out.is_null() {
            let address = (block as usize)
                .checked_add(offset)
                .ok_or(err::ERROR_NOACCESS)?;
            write(out.cast(), &address.to_le_bytes())?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => TRUE,
        Err(code) => {
            crate::teb::set_last_error(code);
            FALSE
        }
    }
}
