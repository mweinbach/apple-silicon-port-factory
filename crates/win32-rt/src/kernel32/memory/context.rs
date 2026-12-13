//! Guest CONTEXT / CONTEXT_EX layout and register selection shared by kernel32
//! and ntdll. Adapted from Wine 12.0-rc2, dlls/ntdll/exception.c (Copyright
//! 1999 Turchanov Sergey and Alexandre Julliard) and dlls/kernelbase/memory.c
//! (Copyright 1997 Alexandre Julliard), LGPL-2.1-or-later.
//!
//! These operate on caller-owned records. The host CPU and its register state
//! play no role. The guest XSTATE_CONFIGURATION in teb.rs advertises compacted
//! x87, SSE and AVX with only the upper halves of YMM in the extended payload.

use crate::ntdll::{
    STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
};
use crate::types::{BOOL, FALSE, NTSTATUS, TRUE};
use std::mem::size_of;
use std::ptr;

const AMD64: u32 = 0x0010_0000;
const I386: u32 = 0x0001_0000;
const ARM64: u32 = 0x0040_0000;
const ARCH_MASK: u32 = AMD64 | I386 | ARM64;
const AMD64_FLOAT: u32 = 8;
const XSTATE: u32 = 0x40;
const LEGACY: u64 = 3;
const AVX: u64 = 4;
pub(crate) const ENABLED_FEATURES: u64 = LEGACY | AVX;
const COMPACTED: u64 = 1 << 63;
const HEADER_SIZE: usize = 64;
const YMM_SIZE: usize = 256;
const EX_SIZE: usize = 32; // Windows reserves 32 bytes but writes three 8-byte chunks.

#[derive(Clone, Copy)]
#[repr(C)]
struct Chunk {
    offset: i32,
    length: u32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Descriptor {
    all: Chunk,
    legacy: Chunk,
    xstate: Chunk,
}
const _: () = assert!(size_of::<Descriptor>() == 24);

struct Layout {
    arch: u32,
    size: usize,
    alignment: usize,
    flags_offset: usize,
    // (start, end, selecting flags) for disjoint ranges in each guest ABI.
    ranges: &'static [(usize, usize, u32)],
}

const X64_LAYOUT: Layout = Layout {
    arch: AMD64,
    size: 0x4d0,
    alignment: 16,
    flags_offset: 0x30,
    ranges: &[
        (0x38, 0x3a, 1),
        (0x3a, 0x42, 4),
        (0x42, 0x48, 1),
        (0x48, 0x78, 0x10),
        (0x78, 0x98, 2),
        (0x98, 0xa0, 1),
        (0xa0, 0xf8, 2),
        (0xf8, 0x100, 1),
        (0x100, 0x2a0, 8),
        (0x4b0, 0x4d0, 0x10),
    ],
};
const X86_LAYOUT: Layout = Layout {
    arch: I386,
    size: 0x2cc,
    alignment: 4,
    flags_offset: 0,
    ranges: &[
        (4, 0x1c, 0x10),
        (0x1c, 0x8c, 8),
        (0x8c, 0x9c, 4),
        (0x9c, 0xb4, 2),
        (0xb4, 0xcc, 1),
        (0xcc, 0x1ec, 0x20),
    ],
};
const ARM64_LAYOUT: Layout = Layout {
    arch: ARM64,
    size: 0x390,
    alignment: 16,
    flags_offset: 0,
    ranges: &[
        (4, 8, 1),
        (8, 0x98, 2),
        (0x98, 0xa0, 0x10),
        (0xa0, 0xf0, 2),
        (0xf0, 0x110, 1),
        (0x110, 0x210, 0x44),
        (0x210, 0x310, 0x84),
        (0x310, 0x318, 0x44),
        (0x318, 0x390, 8),
    ],
};

fn parameters(flags: u32) -> Result<&'static Layout, NTSTATUS> {
    let (layout, groups) = match flags & ARCH_MASK {
        AMD64 => (&X64_LAYOUT, 0x5f),
        I386 => (&X86_LAYOUT, 0x7f),
        ARM64 => (&ARM64_LAYOUT, 0xff),
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    if flags & !(layout.arch | 0xf800_0000 | groups) != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if layout.arch == ARM64 && flags & 0x20 != 0 {
        // XStateArm64 is empty on the emulated x86-64 system.
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(layout)
}

impl Layout {
    fn extended(&self, flags: u32) -> bool {
        self.arch != ARM64 && flags & XSTATE != 0
    }

    fn legacy_size(&self, flags: u32) -> usize {
        if self.arch == I386 && flags & 0x20 == 0 {
            0xcc
        } else {
            self.size
        }
    }

    fn required(&self, flags: u32, mask: u64) -> usize {
        let base = self.size + EX_SIZE;
        if self.extended(flags) {
            base + 63 + xstate_size(mask)
        } else {
            base + self.alignment - 1
        }
    }
}

fn xstate_size(mask: u64) -> usize {
    HEADER_SIZE + if mask & AVX != 0 { YMM_SIZE } else { 0 }
}

fn accessible<T>(p: *const T, bytes: usize, write: bool) -> bool {
    !p.is_null() && super::inaccessible(p as usize, bytes, write).is_none()
}

fn writable<T>(p: *mut T) -> bool {
    accessible(p, size_of::<T>(), true)
}

pub(crate) unsafe fn length(flags: u32, len: *mut u32, mask: u64) -> NTSTATUS {
    let layout = match parameters(flags) {
        Ok(layout) => layout,
        Err(status) => return status,
    };
    if !writable(len) {
        return STATUS_INVALID_PARAMETER;
    }
    len.write_unaligned(layout.required(flags, mask) as u32);
    STATUS_SUCCESS
}

pub(crate) unsafe fn initialize(buf: *mut u8, flags: u32, ex: *mut *mut u8, mask: u64) -> NTSTATUS {
    let layout = match parameters(flags) {
        Ok(layout) => layout,
        Err(status) => return status,
    };
    if !writable(ex) || !accessible(buf, layout.required(flags, mask), true) {
        return STATUS_INVALID_PARAMETER;
    }

    ex.write_unaligned(build_record(buf, layout, flags, mask));
    STATUS_SUCCESS
}

// Caller has already checked the complete buffer, including alignment slack.
unsafe fn build_record(buf: *mut u8, layout: &Layout, flags: u32, mask: u64) -> *mut u8 {
    // Both context sizes and the reserved descriptor size are multiples of
    // the legacy alignment. The combined alignment slack is at most 63.
    let start = buf.add(buf.align_offset(layout.alignment));
    let desc = start.add(layout.size);
    let offset = -(layout.size as i32);
    let (all_size, xstate) = if layout.extended(flags) {
        let after_desc = desc.add(EX_SIZE);
        let xs = after_desc.add(after_desc.align_offset(64));
        let delta = xs as usize - desc as usize;
        let size = xstate_size(mask);
        ptr::write_bytes(xs, 0, size);
        xs.add(8)
            .cast::<u64>()
            .write_unaligned(COMPACTED | (mask & ENABLED_FEATURES));
        (
            layout.size + delta + size,
            Chunk {
                offset: delta as i32,
                length: size as u32,
            },
        )
    } else {
        (
            layout.size + EX_SIZE,
            Chunk {
                offset: 33,
                length: 0,
            },
        )
    };
    start
        .add(layout.flags_offset)
        .cast::<u32>()
        .write_unaligned(flags);
    desc.cast::<Descriptor>().write_unaligned(Descriptor {
        all: Chunk {
            offset,
            length: all_size as u32,
        },
        legacy: Chunk {
            offset,
            length: layout.legacy_size(flags) as u32,
        },
        xstate,
    });
    desc
}

pub(super) unsafe fn initialize_win32(
    buf: *mut u8,
    flags: u32,
    context: *mut *mut u8,
    len: *mut u32,
    mask: u64,
) -> NTSTATUS {
    if !writable(len) || !accessible(len, size_of::<u32>(), false) {
        return STATUS_INVALID_PARAMETER;
    }
    let layout = match parameters(flags) {
        Ok(layout) => layout,
        Err(status) => return status,
    };
    let available = len.read_unaligned() as usize;
    let required = layout.required(flags, mask);
    len.write_unaligned(required as u32);
    if buf.is_null() || available < required {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !writable(context) || !accessible(buf, required, true) {
        return STATUS_INVALID_PARAMETER;
    }
    // Derive the pointer from the layout, without re-reading a mutable
    // descriptor that we have just published into the caller's buffer.
    let desc = build_record(buf, layout, flags, mask);
    context.write_unaligned(desc.sub(layout.size));
    STATUS_SUCCESS
}

unsafe fn descriptor(ex: *mut u8) -> Option<Descriptor> {
    if !accessible(ex, size_of::<Descriptor>(), false) {
        return None;
    }
    Some(ex.cast::<Descriptor>().read_unaligned())
}

impl Descriptor {
    // Guest-supplied signed offsets are relative to CONTEXT_EX. Check both
    // the parent envelope and the native address before using a child range.
    fn child(&self, ex: *mut u8, chunk: Chunk) -> Option<*mut u8> {
        let end = i64::from(chunk.offset) + i64::from(chunk.length);
        let all_end = i64::from(self.all.offset) + i64::from(self.all.length);
        if chunk.offset < self.all.offset || end > all_end {
            return None;
        }
        let addr = (ex as usize).checked_add_signed(chunk.offset as isize)?;
        addr.checked_add(chunk.length as usize)?;
        Some(addr as *mut u8)
    }
}

pub(crate) unsafe fn legacy(ex: *mut u8, len: *mut u32) -> *mut u8 {
    let Some(desc) = descriptor(ex) else {
        return ptr::null_mut();
    };
    let Some(p) = desc.child(ex, desc.legacy) else {
        return ptr::null_mut();
    };
    if !len.is_null() {
        if !writable(len) {
            return ptr::null_mut();
        }
        len.write_unaligned(desc.legacy.length);
    }
    p
}

struct Extended {
    ptr: *mut u8,
    len: usize,
}

impl Extended {
    unsafe fn from_descriptor(ex: *mut u8, desc: Descriptor, write: bool) -> Option<Self> {
        if desc.xstate.offset < size_of::<Descriptor>() as i32
            || desc.xstate.length < HEADER_SIZE as u32
        {
            return None;
        }
        let ptr = desc.child(ex, desc.xstate)?;
        let len = desc.xstate.length as usize;
        accessible(ptr, len, write).then_some(Self { ptr, len })
    }

    unsafe fn get(ex: *mut u8, write: bool) -> Option<Self> {
        Self::from_descriptor(ex, descriptor(ex)?, write)
    }

    unsafe fn mask(&self) -> u64 {
        self.ptr.cast::<u64>().read_unaligned() & !LEGACY
    }

    unsafe fn compaction(&self) -> u64 {
        self.ptr.add(8).cast::<u64>().read_unaligned()
    }

    unsafe fn set_mask(&self, mask: u64) {
        self.ptr
            .cast::<u64>()
            .write_unaligned(mask & ENABLED_FEATURES & !LEGACY);
    }
}

pub(crate) unsafe fn get_mask(ex: *mut u8) -> u64 {
    Extended::get(ex, false).map_or(0, |xs| xs.mask())
}

pub(crate) unsafe fn set_mask(ex: *mut u8, mask: u64) {
    if let Some(xs) = Extended::get(ex, true) {
        xs.set_mask(mask);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Feature {
    offset: u32,
    size: u32,
}

// Prefix of XSTATE_CONFIGURATION through AlignedFeatures.
#[repr(C)]
struct Configuration {
    enabled: u64,
    _volatile: u64,
    _size: u32,
    control: u32,
    features: [Feature; 64],
    _supervisor: u64,
    aligned: u64,
}
const _: () = assert!(size_of::<Configuration>() == 0x228);

unsafe fn locate_impl(
    ex: *mut u8,
    id: u32,
    config: Option<&Configuration>,
    len: *mut u32,
) -> *mut u8 {
    if !(2..64).contains(&id) || (!len.is_null() && !writable(len)) {
        return ptr::null_mut();
    }
    let mask = 1u64 << id;
    let size = match config {
        Some(cfg) => cfg.features[id as usize].size,
        None if id == 2 => YMM_SIZE as u32,
        None => 0,
    };
    if !len.is_null() {
        len.write_unaligned(size);
    }
    let Some(xs) = Extended::get(ex, false) else {
        return ptr::null_mut();
    };
    let offset = match config {
        Some(cfg) if cfg.control & 2 == 0 => {
            let Some(offset) = cfg.features[id as usize].offset.checked_sub(512) else {
                return ptr::null_mut();
            };
            if cfg.enabled & mask == 0 {
                return ptr::null_mut();
            }
            u64::from(offset)
        }
        _ => {
            let compaction = xs.compaction();
            if compaction & mask == 0 {
                return ptr::null_mut();
            }
            let mut offset = HEADER_SIZE as u64;
            if let Some(cfg) = config {
                for i in 2..id {
                    if compaction & (1 << i) != 0 {
                        offset += u64::from(cfg.features[i as usize].size);
                    }
                    if cfg.aligned & (1 << (i + 1)) != 0 {
                        offset = (offset + 63) & !63;
                    }
                }
            }
            offset
        }
    };
    if size == 0 || offset < HEADER_SIZE as u64 || offset + u64::from(size) > xs.len as u64 {
        return ptr::null_mut();
    }
    xs.ptr.add(offset as usize)
}

pub(crate) unsafe fn locate(ex: *mut u8, id: u32, len: *mut u32) -> *mut u8 {
    locate_impl(ex, id, None, len)
}

pub(crate) unsafe fn locate_with_config(
    ex: *mut u8,
    id: u32,
    config: *const u8,
    len: *mut u32,
) -> *mut u8 {
    // KUSER_SHARED_DATA can live in a shadow page on Apple Silicon.
    if config as usize == crate::teb::KUSER_SHARED_DATA + 0x3d8 {
        return locate(ex, id, len);
    }
    if !accessible(config, size_of::<Configuration>(), false) {
        return ptr::null_mut();
    }
    let config = config.cast::<Configuration>().read_unaligned();
    locate_impl(ex, id, Some(&config), len)
}

unsafe fn x64_flags(context: *const u8) -> Option<u32> {
    if !accessible(context, X64_LAYOUT.size, false) {
        return None;
    }
    let flags = context
        .add(X64_LAYOUT.flags_offset)
        .cast::<u32>()
        .read_unaligned();
    (flags & ARCH_MASK == AMD64).then_some(flags)
}

pub(super) unsafe fn locate_feature(context: *mut u8, id: u32, len: *mut u32) -> *mut u8 {
    let Some(flags) = x64_flags(context) else {
        return ptr::null_mut();
    };
    let (offset, size) = match id {
        0 => (0x100, 160),
        1 => (0x1a0, 256),
        _ if flags & XSTATE != 0 => return locate(context.add(X64_LAYOUT.size), id, len),
        _ => return ptr::null_mut(),
    };
    if !len.is_null() {
        if !writable(len) {
            return ptr::null_mut();
        }
        len.write_unaligned(size);
    }
    context.add(offset)
}

pub(super) unsafe fn get_features(context: *const u8, mask: *mut u64) -> BOOL {
    let Some(flags) = x64_flags(context) else {
        return FALSE;
    };
    if !writable(mask) {
        return FALSE;
    }
    let mut features = if flags & AMD64_FLOAT != 0 { LEGACY } else { 0 };
    if flags & XSTATE != 0 {
        let Some(xs) = Extended::get(context.add(X64_LAYOUT.size).cast_mut(), false) else {
            return FALSE;
        };
        features |= xs.mask();
    }
    mask.write_unaligned(features);
    TRUE
}

pub(super) unsafe fn set_features(context: *mut u8, mask: u64) -> BOOL {
    let Some(flags) = x64_flags(context) else {
        return FALSE;
    };
    if mask & LEGACY != 0 {
        let field = context.add(X64_LAYOUT.flags_offset).cast::<u32>();
        if !writable(field) {
            return FALSE;
        }
        field.write_unaligned(flags | AMD64_FLOAT);
    }
    if flags & XSTATE == 0 {
        return (mask & !LEGACY == 0) as BOOL;
    }
    let Some(xs) = Extended::get(context.add(X64_LAYOUT.size), true) else {
        return FALSE;
    };
    xs.set_mask(mask);
    TRUE
}

unsafe fn copy_ranges(layout: &Layout, dst: *mut u8, flags: u32, src: *mut u8) {
    let field = dst.add(layout.flags_offset).cast::<u32>();
    field.write_unaligned(field.read_unaligned() | flags);
    for &(start, end, selection) in layout.ranges {
        if flags & selection != 0 {
            ptr::copy(src.add(start), dst.add(start), end - start);
        }
    }
}

pub(crate) unsafe fn copy(dst: *mut u8, flags: u32, src: *mut u8) -> NTSTATUS {
    let layout = match parameters(flags) {
        Ok(layout) => layout,
        Err(status) => return status,
    };
    if !accessible(src, layout.size, false) || !accessible(dst, layout.size, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let src_flags = src.add(layout.flags_offset).cast::<u32>().read_unaligned();
    let dst_flags = dst.add(layout.flags_offset).cast::<u32>().read_unaligned();
    if src_flags & ARCH_MASK != layout.arch || dst_flags & ARCH_MASK != layout.arch {
        return STATUS_INVALID_PARAMETER;
    }
    let selected = src_flags & flags;
    if layout.extended(selected) {
        if !layout.extended(dst_flags) {
            return STATUS_BUFFER_OVERFLOW;
        }
        return copy_extended(dst.add(layout.size), selected, src.add(layout.size));
    }
    copy_ranges(layout, dst, selected, src);
    STATUS_SUCCESS
}

pub(crate) unsafe fn copy_extended(dst_ex: *mut u8, flags: u32, src_ex: *mut u8) -> NTSTATUS {
    let layout = match parameters(flags) {
        Ok(layout) => layout,
        Err(status) => return status,
    };
    let (Some(d), Some(s)) = (descriptor(dst_ex), descriptor(src_ex)) else {
        return STATUS_INVALID_PARAMETER;
    };
    // RtlCopyExtendedContext uses its explicit selection even when both
    // records have zero ContextFlags, unlike RtlCopyContext.
    let legacy = |desc: Descriptor, ex| {
        if desc.legacy.offset != -(layout.size as i32)
            || (desc.legacy.length as usize) < layout.legacy_size(flags)
            || desc.legacy.length as usize > layout.size
        {
            return None;
        }
        desc.child(
            ex,
            Chunk {
                offset: 0,
                length: size_of::<Descriptor>() as u32,
            },
        )?;
        desc.child(ex, desc.legacy)
    };
    let (Some(dst), Some(src)) = (legacy(d, dst_ex), legacy(s, src_ex)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if !accessible(dst, layout.size, true) || !accessible(src, layout.size, false) {
        return STATUS_INVALID_PARAMETER;
    }
    if !layout.extended(flags) || d.xstate.length < HEADER_SIZE as u32 {
        // A missing XState header is reported after copying the legacy
        // groups (Wine ntdll/tests/exception.c, test_copy_context).
        copy_ranges(layout, dst, flags, src);
        return if layout.extended(flags) {
            STATUS_BUFFER_OVERFLOW
        } else {
            STATUS_SUCCESS
        };
    }
    let (Some(dst_xs), Some(src_xs)) = (
        Extended::from_descriptor(dst_ex, d, true),
        Extended::from_descriptor(src_ex, s, false),
    ) else {
        return STATUS_INVALID_PARAMETER;
    };
    copy_ranges(layout, dst, flags, src);
    let mask = src_xs.mask() & ENABLED_FEATURES;
    let compaction = COMPACTED | (src_xs.compaction() & ENABLED_FEATURES);
    ptr::write_bytes(dst_xs.ptr, 0, HEADER_SIZE);
    dst_xs.set_mask(mask);
    dst_xs.ptr.add(8).cast::<u64>().write_unaligned(compaction);
    // With a complete header but insufficient feature storage, Windows
    // retains the mask and skips the out-of-range payload.
    if mask & AVX != 0 && dst_xs.len >= xstate_size(AVX) && src_xs.len >= xstate_size(AVX) {
        ptr::copy(
            src_xs.ptr.add(HEADER_SIZE),
            dst_xs.ptr.add(HEADER_SIZE),
            YMM_SIZE,
        );
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        CopyContext, InitializeContext, InitializeContext2, LocateXStateFeature,
        SetXStateFeaturesMask,
    };
    use crate::kernel32::sysinfo::{GetEnabledXStateFeatures, GetXStateFeaturesMask};
    use crate::types::err;

    #[repr(align(64))]
    struct Buffer([u8; 2048]);

    #[test]
    fn initialize_context_checks_flags_and_sizes_before_touching_the_record() {
        unsafe {
            let mut buf = Buffer([0xaa; 2048]);
            let mut side = [0x55u8; 16];
            let len = side.as_mut_ptr().add(1).cast::<u32>();
            let out = side.as_mut_ptr().add(6).cast::<*mut u8>();
            let base = buf.0.as_mut_ptr().add(3);

            for invalid in [0, AMD64 | I386, AMD64 | 0x20, I386 | 0x100] {
                assert_eq!(InitializeContext(base.cast(), invalid, out, len), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(side, [0x55; 16]);
            }
            assert_eq!(
                InitializeContext(base.cast(), AMD64, out, ptr::null_mut()),
                FALSE
            );
            assert_eq!(
                InitializeContext(ptr::null_mut(), AMD64, ptr::null_mut(), len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(len.read_unaligned(), 0x4ff);
            len.write_unaligned(0x4fe);
            assert_eq!(InitializeContext(base.cast(), AMD64, out, len), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(len.read_unaligned(), 0x4ff);
            assert_eq!(&side[5..], &[0x55; 11]);
            assert_eq!(
                InitializeContext(base.cast(), AMD64, ptr::null_mut(), len),
                FALSE
            );
            assert_eq!(buf.0, [0xaa; 2048]);

            for (flags, expected, align, size, legacy_len) in [
                (AMD64 | 0x1f, 0x4ff, 16, 0x4d0, 0x4d0),
                (I386 | 1, 0x2ef, 4, 0x2cc, 0xcc),
                (I386 | 0x20, 0x2ef, 4, 0x2cc, 0x2cc),
                (ARM64 | 0x40, 0x3bf, 16, 0x390, 0x390),
            ] {
                buf.0.fill(0xaa);
                len.write_unaligned(2045);
                crate::teb::set_last_error(0x1234);
                assert_eq!(InitializeContext(base.cast(), flags, out, len), TRUE);
                assert_eq!(crate::teb::last_error(), 0x1234);
                let ctx = out.read_unaligned();
                assert_eq!(ctx, buf.0.as_mut_ptr().add(align));
                assert_eq!(len.read_unaligned(), expected);
                let offset = if flags & AMD64 != 0 { 0x30 } else { 0 };
                assert_eq!(ctx.add(offset).cast::<u32>().read_unaligned(), flags);
                assert!(buf.0[..align + offset].iter().all(|&b| b == 0xaa));
                assert!(buf.0[align + offset + 4..align + size]
                    .iter()
                    .all(|&b| b == 0xaa));
                let desc = ctx.add(size).cast::<Descriptor>().read_unaligned();
                assert_eq!(
                    (desc.all.offset, desc.all.length),
                    (-(size as i32), size as u32 + 32)
                );
                assert_eq!(
                    (desc.legacy.offset, desc.legacy.length),
                    (-(size as i32), legacy_len)
                );
                assert_eq!((desc.xstate.offset, desc.xstate.length), (33, 0));
                assert!(buf.0[align + size + 24..].iter().all(|&b| b == 0xaa));
                assert_eq!(
                    (side[0], side[5], side[14], side[15]),
                    (0x55, 0x55, 0x55, 0x55)
                );
            }
            assert_eq!(
                InitializeContext(base.cast(), ARM64 | 0x20, out, len),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn compacted_context_alignment_masks_and_locations_match_guest_xsave() {
        unsafe {
            let mut buf = Buffer([0xbb; 2048]);
            let mut ctx = ptr::null_mut();
            let mut mask_bytes = [0xccu8; 10];
            let mask = mask_bytes.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(GetEnabledXStateFeatures(), 7);
            for skip in 0..64 {
                for (requested, required, size, compacted) in [
                    (0, 0x56f, 64, COMPACTED),
                    (3, 0x56f, 64, COMPACTED | 3),
                    (4, 0x66f, 320, COMPACTED | 4),
                    (u64::MAX, 0x66f, 320, COMPACTED | 7),
                ] {
                    buf.0.fill(0xbb);
                    let mut len = required;
                    let base = buf.0.as_mut_ptr().add(skip);
                    let flags = AMD64 | XSTATE;
                    assert_eq!(
                        InitializeContext2(base.cast(), flags, &mut ctx, &mut len, requested),
                        TRUE
                    );
                    assert_eq!(len, required);
                    assert_eq!(ctx as usize & 15, 0);
                    let ex = ctx.add(0x4d0);
                    let d = ex.cast::<Descriptor>().read_unaligned();
                    let xs = ex.add(d.xstate.offset as usize);
                    assert_eq!(xs as usize & 63, 0);
                    assert_eq!(d.xstate.length, size);
                    assert_eq!(d.all.length, 0x4d0 + d.xstate.offset as u32 + size);
                    assert!(buf.0[skip + required as usize..].iter().all(|&b| b == 0xbb));
                    assert_eq!(xs.cast::<u64>().read_unaligned(), 0);
                    assert_eq!(xs.add(8).cast::<u64>().read_unaligned(), compacted);
                    assert!(std::slice::from_raw_parts(xs.add(16), size as usize - 16)
                        .iter()
                        .all(|&b| b == 0));
                    assert_eq!(LocateXStateFeature(ctx, 0, &mut len), ctx.add(0x100).cast());
                    assert_eq!(len, 160);
                    assert_eq!(LocateXStateFeature(ctx, 1, &mut len), ctx.add(0x1a0).cast());
                    assert_eq!(len, 256);
                    len = 0;
                    let ymm = LocateXStateFeature(ctx, 2, &mut len);
                    assert_eq!(len, 256);
                    assert_eq!(
                        ymm,
                        if requested & 4 == 0 {
                            ptr::null_mut()
                        } else {
                            xs.add(64).cast()
                        }
                    );
                    assert_eq!(GetXStateFeaturesMask(ctx, mask), TRUE);
                    assert_eq!(mask.read_unaligned(), 0);
                    assert_eq!(SetXStateFeaturesMask(ctx, u64::MAX), TRUE);
                    assert_eq!(GetXStateFeaturesMask(ctx, mask), TRUE);
                    assert_eq!(mask.read_unaligned(), 7);
                    assert_eq!(xs.cast::<u64>().read_unaligned(), 4);
                    assert_eq!(xs.add(8).cast::<u64>().read_unaligned(), compacted);
                    assert_eq!(SetXStateFeaturesMask(ctx, 0), TRUE);
                    assert_eq!(GetXStateFeaturesMask(ctx, mask), TRUE);
                    assert_eq!(mask.read_unaligned(), 3);
                }
            }
            let mut len = 2048;
            assert_eq!(
                InitializeContext(buf.0.as_mut_ptr().cast(), AMD64, &mut ctx, &mut len),
                TRUE
            );
            len = 0xbaad;
            assert!(LocateXStateFeature(ctx, 2, &mut len).is_null());
            assert_eq!(len, 0xbaad);
            assert_eq!(SetXStateFeaturesMask(ctx, 4), FALSE);
            assert_eq!(SetXStateFeaturesMask(ctx, 1), TRUE);
            assert_eq!(GetXStateFeaturesMask(ctx, mask), TRUE);
            assert_eq!(mask.read_unaligned(), 3);
            assert_eq!((mask_bytes[0], mask_bytes[9]), (0xcc, 0xcc));
            assert_eq!(GetXStateFeaturesMask(ctx, ptr::null_mut()), FALSE);
            assert_eq!(GetXStateFeaturesMask(ptr::null(), mask), FALSE);
            assert_eq!(SetXStateFeaturesMask(ptr::null_mut(), 0), FALSE);
        }
    }

    #[test]
    fn copy_context_selects_only_the_requested_guest_registers_when_unaligned() {
        // Independent byte ranges from the corresponding CONTEXT layouts.
        let cases: &[(u32, usize, usize, &[(usize, usize)])] = &[
            (
                AMD64 | 1,
                0x4d0,
                0x30,
                &[(0x38, 0x3a), (0x42, 0x48), (0x98, 0xa0), (0xf8, 0x100)],
            ),
            (AMD64 | 4, 0x4d0, 0x30, &[(0x3a, 0x42)]),
            (AMD64 | 8, 0x4d0, 0x30, &[(0x100, 0x2a0)]),
            (AMD64 | 0x10, 0x4d0, 0x30, &[(0x48, 0x78), (0x4b0, 0x4d0)]),
            (I386 | 0x20, 0x2cc, 0, &[(0xcc, 0x1ec)]),
            (I386 | 0x1a, 0x2cc, 0, &[(4, 0x8c), (0x9c, 0xb4)]),
            (ARM64 | 2, 0x390, 0, &[(8, 0x98), (0xa0, 0xf0)]),
            (ARM64 | 0x10, 0x390, 0, &[(0x98, 0xa0)]),
            (ARM64 | 0x40, 0x390, 0, &[(0x110, 0x210), (0x310, 0x318)]),
            (ARM64 | 0x80, 0x390, 0, &[(0x210, 0x310)]),
        ];
        unsafe {
            for &(flags, size, flag_offset, ranges) in cases {
                let mut src_buf = Buffer([0x33; 2048]);
                let mut dst_buf = Buffer([0x77; 2048]);
                let src = src_buf.0.as_mut_ptr().add(1);
                let dst = dst_buf.0.as_mut_ptr().add(3);
                let previous = (flags & ARCH_MASK) | 0x8000_0000;
                src.add(flag_offset).cast::<u32>().write_unaligned(flags);
                dst.add(flag_offset).cast::<u32>().write_unaligned(previous);
                assert_eq!(CopyContext(dst, flags, src), TRUE);
                assert_eq!(
                    dst.add(flag_offset).cast::<u32>().read_unaligned(),
                    previous | flags
                );
                for offset in 0..size {
                    if (flag_offset..flag_offset + 4).contains(&offset) {
                        continue;
                    }
                    let selected = ranges
                        .iter()
                        .any(|&(start, end)| (start..end).contains(&offset));
                    assert_eq!(
                        dst.add(offset).read(),
                        if selected { 0x33 } else { 0x77 },
                        "flags={flags:#x} offset={offset:#x}"
                    );
                }
                assert_eq!((dst_buf.0[2], dst_buf.0[3 + size]), (0x77, 0x77));
            }
        }
    }

    #[test]
    fn extended_copy_rejects_invalid_envelopes_and_distinguishes_header_from_payload() {
        unsafe {
            let mut input = Buffer([0x51; 2048]);
            let mut output = Buffer([0x62; 2048]);
            let flags = AMD64 | XSTATE | 2;
            let (mut src_ex, mut dst_ex) = (ptr::null_mut(), ptr::null_mut());
            assert_eq!(
                initialize(input.0.as_mut_ptr(), flags, &mut src_ex, u64::MAX),
                STATUS_SUCCESS
            );
            assert_eq!(
                initialize(output.0.as_mut_ptr(), flags, &mut dst_ex, u64::MAX),
                STATUS_SUCCESS
            );
            let desc = dst_ex.cast::<Descriptor>();
            let original = desc.read_unaligned();
            let ymm = locate(dst_ex, 2, ptr::null_mut());
            assert!(!ymm.is_null());
            ptr::write_bytes(ymm, 0x3f, YMM_SIZE);
            set_mask(src_ex, 4);
            let mut damaged = original;
            damaged.legacy.length = 1;
            desc.write_unaligned(damaged);
            assert_eq!(
                copy_extended(dst_ex, flags, src_ex),
                STATUS_INVALID_PARAMETER
            );
            damaged = original;
            damaged.all.length = X64_LAYOUT.size as u32;
            desc.write_unaligned(damaged);
            assert_eq!(
                copy_extended(dst_ex, flags, src_ex),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(output.0[0x78], 0x62);

            damaged = original;
            damaged.xstate.length = 0;
            desc.write_unaligned(damaged);
            assert_eq!(copy_extended(dst_ex, flags, src_ex), STATUS_BUFFER_OVERFLOW);
            assert_eq!(output.0[0x78], 0x51);
            damaged.xstate.length = HEADER_SIZE as u32;
            desc.write_unaligned(damaged);
            assert_eq!(copy_extended(dst_ex, flags, src_ex), STATUS_SUCCESS);
            assert_eq!(get_mask(dst_ex), 4);
            assert!(locate(dst_ex, 2, ptr::null_mut()).is_null());
            assert_eq!(std::slice::from_raw_parts(ymm, YMM_SIZE), &[0x3f; YMM_SIZE]);
        }
    }

    #[test]
    fn copy_context_selects_available_registers_and_reports_missing_extended_storage() {
        unsafe {
            let mut src_buf = Buffer([0x51; 2048]);
            let mut dst_buf = Buffer([0x62; 2048]);
            let (mut src, mut dst) = (ptr::null_mut(), ptr::null_mut());
            let mut len = 2048;
            let flags = AMD64 | XSTATE | 2;
            assert_eq!(
                InitializeContext(src_buf.0.as_mut_ptr().cast(), flags, &mut src, &mut len),
                TRUE
            );
            assert_eq!(
                InitializeContext(dst_buf.0.as_mut_ptr().cast(), AMD64, &mut dst, &mut len),
                TRUE
            );
            assert_eq!(CopyContext(dst, flags, src), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(dst.add(0x30).cast::<u32>().read_unaligned(), AMD64);
            assert_eq!(dst.add(0x78).read(), 0x62);
            assert_eq!(CopyContext(dst, AMD64 | 0x100, src), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CopyContext(dst, AMD64 | 0x1f, src), TRUE);
            assert_eq!(dst.add(0x30).cast::<u32>().read_unaligned(), AMD64 | 2);
            for off in 0..0x4d0 {
                if !(0x30..0x34).contains(&off) {
                    let selected = (0x78..0x98).contains(&off) || (0xa0..0xf8).contains(&off);
                    assert_eq!(
                        dst.add(off).read(),
                        if selected { 0x51 } else { 0x62 },
                        "{off:#x}"
                    );
                }
            }
            len = 2048;
            assert_eq!(
                InitializeContext(dst_buf.0.as_mut_ptr().cast(), flags, &mut dst, &mut len),
                TRUE
            );
            let src_ymm = LocateXStateFeature(src, 2, ptr::null_mut()).cast::<u8>();
            let dst_ymm = LocateXStateFeature(dst, 2, ptr::null_mut()).cast::<u8>();
            assert!(!src_ymm.is_null() && !dst_ymm.is_null());
            ptr::write_bytes(src_ymm, 0x31, YMM_SIZE);
            assert_eq!(CopyContext(dst, flags, src), TRUE);
            assert_eq!(dst_ymm.read(), 0);
            assert_eq!(SetXStateFeaturesMask(src, 4), TRUE);
            assert_eq!(CopyContext(dst, flags, src), TRUE);
            assert_eq!(
                std::slice::from_raw_parts(dst_ymm, YMM_SIZE),
                &[0x31; YMM_SIZE]
            );
            let mut actual = 0;
            assert_eq!(GetXStateFeaturesMask(dst, &mut actual), TRUE);
            assert_eq!(actual, 4);
            // Corrupt the descriptor to point outside its allocation.
            let ex = dst.add(0x4d0);
            ex.add(16).cast::<i32>().write_unaligned(i32::MAX);
            assert!(LocateXStateFeature(dst, 2, &mut len).is_null());
            assert_eq!(SetXStateFeaturesMask(dst, 4), FALSE);
            assert_eq!(GetXStateFeaturesMask(dst, &mut actual), FALSE);
            assert_eq!(CopyContext(dst, flags, src), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
