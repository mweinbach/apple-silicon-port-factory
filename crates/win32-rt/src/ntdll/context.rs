//! NT entry points for caller-owned CONTEXT and CONTEXT_EX records.
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{exception.c,process.c},
//! dlls/ntdll/tests/{exception.c,wow64.c} and include/winternl.h.
//! Copyright (C) 1999 Turchanov Sergey, 1996-1998 Marcus Meissner,
//! 1999, 2005, 2018, 2021 Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Share the guest layout and XSTATE configuration with kernel32. The NT
//! callers receive raw status values and a pointer to the CONTEXT_EX header.

use crate::kernel32::memory::{context as records, inaccessible};
use crate::types::{LPVOID, NTSTATUS};

pub unsafe extern "win64" fn RtlCopyContext(dst: *mut u8, flags: u32, src: *mut u8) -> NTSTATUS {
    records::copy(dst, flags, src)
}

pub unsafe extern "win64" fn RtlCopyExtendedContext(
    dst: *mut u8,
    flags: u32,
    src: *mut u8,
) -> NTSTATUS {
    records::copy_extended(dst, flags, src)
}

pub extern "win64" fn RtlGetEnabledExtendedFeatures(mask: u64) -> u64 {
    records::ENABLED_FEATURES & mask
}

pub unsafe extern "win64" fn RtlGetExtendedContextLength(flags: u32, length: *mut u32) -> NTSTATUS {
    RtlGetExtendedContextLength2(flags, length, u64::MAX)
}

pub unsafe extern "win64" fn RtlGetExtendedContextLength2(
    flags: u32,
    length: *mut u32,
    compaction_mask: u64,
) -> NTSTATUS {
    records::length(flags, length, compaction_mask)
}

pub unsafe extern "win64" fn RtlInitializeExtendedContext(
    buffer: LPVOID,
    flags: u32,
    context_ex: *mut *mut u8,
) -> NTSTATUS {
    RtlInitializeExtendedContext2(buffer, flags, context_ex, u64::MAX)
}

pub unsafe extern "win64" fn RtlInitializeExtendedContext2(
    buffer: LPVOID,
    flags: u32,
    context_ex: *mut *mut u8,
    compaction_mask: u64,
) -> NTSTATUS {
    records::initialize(buffer.cast(), flags, context_ex, compaction_mask)
}

pub unsafe extern "win64" fn RtlGetExtendedFeaturesMask(context_ex: *mut u8) -> u64 {
    records::get_mask(context_ex)
}

pub unsafe extern "win64" fn RtlSetExtendedFeaturesMask(context_ex: *mut u8, mask: u64) {
    records::set_mask(context_ex, mask)
}

pub unsafe extern "win64" fn RtlLocateExtendedFeature(
    context_ex: *mut u8,
    feature: u32,
    length: *mut u32,
) -> LPVOID {
    records::locate(context_ex, feature, length).cast()
}

pub unsafe extern "win64" fn RtlLocateExtendedFeature2(
    context_ex: *mut u8,
    feature: u32,
    config: *const u8,
    length: *mut u32,
) -> LPVOID {
    records::locate_with_config(context_ex, feature, config, length).cast()
}

pub unsafe extern "win64" fn RtlLocateLegacyContext(
    context_ex: *mut u8,
    length: *mut u32,
) -> LPVOID {
    records::legacy(context_ex, length).cast()
}

// WOW64_CPURESERVED contains two USHORTs. Compute addresses only. The
// caller need not have initialized the area that follows this header.
pub unsafe extern "win64" fn RtlWow64GetCpuAreaInfo(
    cpu: *mut u8,
    _reserved: u32,
    info: *mut u8,
) -> NTSTATUS {
    use super::{STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};

    if cpu.is_null() || info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if inaccessible(cpu as usize, 4, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    let machine = cpu.add(2).cast::<u16>().read_unaligned();
    // (alignment, legacy size, ContextFlags offset, ContextFlag)
    let (alignment, size, offset, flag) = match machine {
        0x014c => (4, 0x2cc, 0x00, 0x0001_0040),  // I386 with XSTATE
        0x8664 => (16, 0x4d0, 0x30, 0x0010_0000), // AMD64
        0x01c4 => (8, 0x1a0, 0x00, 0x0020_0000),  // ARMNT
        0xaa64 => (16, 0x390, 0x00, 0x0040_0000), // ARM64
        _ => return STATUS_INVALID_PARAMETER,
    };
    let mut length = 0;
    if RtlGetExtendedContextLength(flag, &mut length) != STATUS_SUCCESS {
        // For architectures with no CONTEXT_EX support, notably ARMNT.
        length = size;
    }
    let Some(context) = (cpu as usize)
        .checked_add(4)
        .and_then(|p| p.checked_next_multiple_of(alignment))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(context_ex) = context
        .checked_add(length as usize)
        .and_then(|p| p.checked_next_multiple_of(8))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(end) = context_ex.checked_add(8) else {
        return STATUS_INVALID_PARAMETER;
    };
    if inaccessible(info as usize, 0x30, true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Win64 WOW64_CPU_AREA_INFO. ContextEx designates a pointer slot, and
    // the two padding bytes following Machine are not fields.
    info.cast::<usize>().write_unaligned(context);
    info.add(8).cast::<usize>().write_unaligned(context_ex);
    info.add(0x10)
        .cast::<usize>()
        .write_unaligned(context + offset);
    info.add(0x18).cast::<*mut u8>().write_unaligned(cpu);
    info.add(0x20).cast::<u32>().write_unaligned(flag);
    info.add(0x24).cast::<u16>().write_unaligned(machine);
    info.add(0x28).cast::<usize>().write_unaligned(end);
    STATUS_SUCCESS
}

// Initialize a Win64 CONTEXT for a newly created thread (PHNT ntrtl.h /
// ReactOS sdk/lib/rtl/amd64/stubs.c). Zeroes the 0x4D0-byte legacy CONTEXT
// and populates user-mode segments, default MXCSR/x87 CW, EFlags, Rcx, Rsp
// and Rip without modifying any remote process state.
pub unsafe extern "win64" fn RtlInitializeContext(
    _process_handle: crate::types::HANDLE,
    thread_context: *mut u8,
    thread_start_param: LPVOID,
    thread_start_address: LPVOID,
    stack_base: LPVOID,
) {
    const CONTEXT_SIZE: usize = 0x4D0;
    const CONTEXT_INIT_FLAGS: u32 = 0x0010_0007; // CONTEXT_AMD64 | CONTROL | INTEGER | SEGMENTS
    if thread_context.is_null() || inaccessible(thread_context as usize, CONTEXT_SIZE, true).is_some()
    {
        return;
    }
    let mut ctx = [0u8; CONTEXT_SIZE];
    ctx[0x30..0x34].copy_from_slice(&CONTEXT_INIT_FLAGS.to_le_bytes());
    ctx[0x34..0x38].copy_from_slice(&0x1F80u32.to_le_bytes()); // MxCsr
    ctx[0x38..0x3A].copy_from_slice(&0x0033u16.to_le_bytes()); // SegCs
    ctx[0x3A..0x3C].copy_from_slice(&0x002Bu16.to_le_bytes()); // SegDs
    ctx[0x3C..0x3E].copy_from_slice(&0x002Bu16.to_le_bytes()); // SegEs
    ctx[0x3E..0x40].copy_from_slice(&0x0053u16.to_le_bytes()); // SegFs
    ctx[0x40..0x42].copy_from_slice(&0x002Bu16.to_le_bytes()); // SegGs
    ctx[0x42..0x44].copy_from_slice(&0x002Bu16.to_le_bytes()); // SegSs
    ctx[0x44..0x48].copy_from_slice(&0x0202u32.to_le_bytes()); // EFlags
    ctx[0x80..0x88].copy_from_slice(&(thread_start_param as u64).to_le_bytes()); // Rcx
    let rsp = if stack_base.is_null() {
        0u64
    } else {
        ((stack_base as u64) & !0xFu64).wrapping_sub(8)
    };
    ctx[0x98..0xA0].copy_from_slice(&rsp.to_le_bytes()); // Rsp
    ctx[0xF8..0x100].copy_from_slice(&(thread_start_address as u64).to_le_bytes()); // Rip
    // Default XMM_SAVE_AREA32 control state (ControlWord=0x027F, MxCsr=0x1F80, MxCsr_Mask=0xFFFF).
    ctx[0x100..0x102].copy_from_slice(&0x027Fu16.to_le_bytes());
    ctx[0x118..0x11C].copy_from_slice(&0x1F80u32.to_le_bytes());
    ctx[0x11C..0x120].copy_from_slice(&0xFFFFu32.to_le_bytes());
    let _ = crate::kernel32::memory::write_guest_io_bytes(thread_context, &ctx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{
        STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_SUCCESS,
    };
    use std::ptr::{null, null_mut};

    const X64: u32 = 0x0010_0000;
    const X86: u32 = 0x0001_0000;
    const ARM64: u32 = 0x0040_0000;
    const XSTATE: u32 = 0x40;

    #[repr(align(64))]
    struct Buffer([u8; 0x700]);

    unsafe fn init(buf: &mut Buffer, flags: u32) -> *mut u8 {
        let mut ex = null_mut();
        assert_eq!(
            RtlInitializeExtendedContext(buf.0.as_mut_ptr().cast(), flags, &mut ex),
            STATUS_SUCCESS
        );
        assert!(!ex.is_null());
        ex
    }

    unsafe fn xstate(ex: *mut u8) -> *mut u8 {
        let offset = ex.add(16).cast::<i32>().read_unaligned();
        assert!((32..96).contains(&offset));
        let xs = ex.add(offset as usize);
        assert_eq!(xs as usize % 64, 0);
        xs
    }

    #[test]
    fn lengths_include_alignment_and_only_selected_xstate_features() {
        unsafe {
            let mut raw = [0xccu8; 6];
            let len = raw.as_mut_ptr().add(1).cast::<u32>();
            for flags in [0, X64 | X86, X64 | 0x20] {
                assert_eq!(
                    RtlGetExtendedContextLength(flags, len),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                RtlGetExtendedContextLength(ARM64 | 0x20, len),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(raw, [0xcc; 6]);
            assert_eq!(
                RtlGetExtendedContextLength(X64, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            for (flags, expected) in [
                (X64, 0x4ff),
                (X86, 0x2ef),
                (ARM64, 0x3bf),
                (X64 | XSTATE, 0x66f),
                (X86 | XSTATE, 0x46b),
            ] {
                assert_eq!(RtlGetExtendedContextLength(flags, len), STATUS_SUCCESS);
                assert_eq!(len.read_unaligned(), expected);
            }
            for (mask, expected) in [(0, 0x56f), (!4, 0x56f), (4, 0x66f)] {
                assert_eq!(
                    RtlGetExtendedContextLength2(X64 | XSTATE, len, mask),
                    STATUS_SUCCESS
                );
                assert_eq!(len.read_unaligned(), expected);
            }
            assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn initialization_returns_the_descriptor_and_preserves_legacy_bytes() {
        unsafe {
            let mut buf = Buffer([0xbb; 0x700]);
            let mut slot = [0xccu8; 10];
            let ex_ptr = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let start = buf.0.as_mut_ptr().add(1);
            assert_eq!(
                RtlInitializeExtendedContext(start.cast(), 0, ex_ptr),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(slot, [0xcc; 10]);
            for (flags, align, size, legacy) in [
                (X86, 4, 0x2cc, 0xcc),
                (X86 | 0x20, 4, 0x2cc, 0x2cc),
                (X64, 16, 0x4d0, 0x4d0),
                (ARM64, 16, 0x390, 0x390),
            ] {
                assert_eq!(
                    RtlInitializeExtendedContext(start.cast(), flags, ex_ptr),
                    STATUS_SUCCESS
                );
                let ex = ex_ptr.read_unaligned();
                let mut len = 0;
                let base = start.add(align - 1);
                assert_eq!(ex, base.add(size));
                assert_eq!(RtlLocateLegacyContext(ex, &mut len), base.cast());
                assert_eq!(len, legacy);
                assert_eq!(ex.add(16).cast::<u32>().read_unaligned(), 33);
                assert_eq!(ex.add(20).cast::<u32>().read_unaligned(), 0);
                assert_eq!(ex.add(24).read(), 0xbb);
                assert_eq!(base.add(0x50).read(), 0xbb);
            }
            assert_eq!((slot[0], slot[9]), (0xcc, 0xcc));
            assert!(RtlLocateLegacyContext(null_mut(), null_mut()).is_null());
        }
    }

    #[test]
    fn masks_exclude_legacy_registers_and_preserve_compaction() {
        unsafe {
            assert_eq!(RtlGetEnabledExtendedFeatures(!0), 7);
            assert_eq!(RtlGetEnabledExtendedFeatures((1 << 47) | 5), 5);
            let mut buf = Buffer([0xbb; 0x700]);
            let ex = init(&mut buf, X64 | XSTATE);
            let xs = xstate(ex);
            let mut len = 0xdeadbeef;
            for id in [0, 1, 64, u32::MAX] {
                assert!(RtlLocateExtendedFeature(ex, id, &mut len).is_null());
                assert_eq!(len, 0xdeadbeef);
            }
            let avx = RtlLocateExtendedFeature(ex, 2, &mut len);
            assert_eq!(avx, xs.add(64).cast());
            assert_eq!(len, 256);
            let kuser = (crate::teb::KUSER_SHARED_DATA + 0x3d8) as *const u8;
            assert_eq!(RtlLocateExtendedFeature2(ex, 2, kuser, null_mut()), avx);
            assert_eq!(RtlGetExtendedFeaturesMask(ex), 0);
            xs.cast::<u64>().write_unaligned((1 << 47) | 7);
            assert_eq!(RtlGetExtendedFeaturesMask(ex), (1 << 47) | 4);
            RtlSetExtendedFeaturesMask(ex, u64::MAX);
            assert_eq!(RtlGetExtendedFeaturesMask(ex), 4);
            assert_eq!(xs.add(8).cast::<u64>().read_unaligned(), (1 << 63) | 7);

            let mut compact = null_mut();
            assert_eq!(
                RtlInitializeExtendedContext2(
                    buf.0.as_mut_ptr().cast(),
                    X64 | XSTATE,
                    &mut compact,
                    3
                ),
                STATUS_SUCCESS
            );
            assert_eq!(compact.add(20).cast::<u32>().read_unaligned(), 64);
            len = 0;
            assert!(RtlLocateExtendedFeature(compact, 2, &mut len).is_null());
            assert_eq!(len, 256);
        }
    }

    #[test]
    fn feature2_uses_the_supplied_configuration_and_rejects_out_of_range_data() {
        unsafe {
            let mut buf = Buffer([0; 0x700]);
            let ex = init(&mut buf, X64 | XSTATE);
            let xs = xstate(ex);
            let mut len = 0xdeadbeef;
            assert!(RtlLocateExtendedFeature2(ex, 35, null(), &mut len).is_null());
            assert_eq!(len, 0xdeadbeef);

            let mut raw = [0u8; 0x400];
            let cfg = raw.as_mut_ptr().add(1);
            let feature = cfg.add(0x18 + 35 * 8).cast::<u32>();
            cfg.cast::<u64>().write_unaligned(1 << 35);
            feature.write_unaligned(512 + 100);
            feature.add(1).write_unaligned(9);
            assert_eq!(
                RtlLocateExtendedFeature2(ex, 35, cfg, &mut len),
                xs.add(100).cast()
            );
            assert_eq!(len, 9);
            feature.write_unaligned(512 + 319);
            assert!(RtlLocateExtendedFeature2(ex, 35, cfg, null_mut()).is_null());

            // Compacted feature 35 follows a 17-byte feature 2 and is
            // rounded to the next 64-byte boundary after the header.
            cfg.add(0x14).cast::<u32>().write_unaligned(2);
            cfg.add(0x18 + 2 * 8 + 4).cast::<u32>().write_unaligned(17);
            cfg.add(0x220).cast::<u64>().write_unaligned(1 << 35);
            let mask = xs.add(8).cast::<u64>();
            mask.write_unaligned((1 << 63) | (1 << 35) | 4);
            assert_eq!(
                RtlLocateExtendedFeature2(ex, 35, cfg, &mut len),
                xs.add(128).cast()
            );
            mask.write_unaligned((1 << 63) | 4);
            assert!(RtlLocateExtendedFeature2(ex, 35, cfg, &mut len).is_null());
            assert_eq!(len, 9);
        }
    }

    #[test]
    fn copy_context_intersects_source_flags_but_extended_copy_uses_explicit_flags() {
        unsafe {
            let mut src_buf = Buffer([0x51; 0x700]);
            let mut dst_buf = Buffer([0x62; 0x700]);
            let src_ex = init(&mut src_buf, X64 | XSTATE | 2);
            let dst_ex = init(&mut dst_buf, X64 | XSTATE);
            let src = RtlLocateLegacyContext(src_ex, null_mut()).cast::<u8>();
            let dst = RtlLocateLegacyContext(dst_ex, null_mut()).cast::<u8>();
            let src_flags = src.add(0x30).cast::<u32>();
            let dst_flags = dst.add(0x30).cast::<u32>();
            let src_avx = RtlLocateExtendedFeature(src_ex, 2, null_mut()).cast::<u8>();
            let dst_avx = RtlLocateExtendedFeature(dst_ex, 2, null_mut()).cast::<u8>();
            assert!(!src_avx.is_null() && !dst_avx.is_null());
            src_avx.add(255).write(0xad);
            RtlSetExtendedFeaturesMask(src_ex, 4);

            let flags = X64 | XSTATE | 3;
            dst_flags.write_unaligned(X64);
            assert_eq!(RtlCopyContext(dst, flags, src), STATUS_BUFFER_OVERFLOW);
            assert_eq!(dst.add(0x78).read(), 0x62);
            src_flags.write_unaligned(X64 | 2);
            assert_eq!(RtlCopyContext(dst, flags, src), STATUS_SUCCESS);
            assert_eq!(dst_flags.read_unaligned(), X64 | 2);
            assert_eq!(dst.add(0x78).read(), 0x51);
            assert_eq!(dst.add(0xf8).read(), 0x62);
            assert_eq!(dst_avx.add(255).read(), 0);

            src_flags.write_unaligned(0);
            dst_flags.write_unaligned(0);
            assert_eq!(RtlCopyContext(dst, flags, src), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlCopyExtendedContext(dst_ex, flags, src_ex),
                STATUS_SUCCESS
            );
            assert_eq!(dst_flags.read_unaligned(), flags);
            assert_eq!(dst.add(0xf8).read(), 0x51);
            assert_eq!(dst_avx.add(255).read(), 0xad);
            assert_eq!(RtlGetExtendedFeaturesMask(dst_ex), 4);

            dst_ex.add(20).cast::<u32>().write_unaligned(0);
            dst_flags.write_unaligned(0);
            assert_eq!(
                RtlCopyExtendedContext(dst_ex, flags, src_ex),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(dst_flags.read_unaligned(), flags);
        }
    }

    #[test]
    fn wow64_area_uses_guest_machine_alignment_and_extended_record_size() {
        unsafe {
            let mut buffer = [0xabu8; 0x540];
            for (machine, alignment, length, offset, flag) in [
                (0x014cu16, 4, 0x46b, 0, X86 | XSTATE),
                (0x8664, 16, 0x4ff, 0x30, X64),
                (0x01c4, 8, 0x1a0, 0, 0x0020_0000),
                (0xaa64, 16, 0x3bf, 0, ARM64),
            ] {
                for i in 0..16 {
                    let cpu = buffer.as_mut_ptr().add(i);
                    cpu.add(2).cast::<u16>().write_unaligned(machine);
                    let before = buffer;
                    let mut raw = [0xccu8; 50];
                    let out = raw.as_mut_ptr().add(1);
                    assert_eq!(RtlWow64GetCpuAreaInfo(cpu, 7, out), STATUS_SUCCESS);
                    let context = (cpu as usize + 4 + alignment - 1) & !(alignment - 1);
                    let ex = (context + length + 7) & !7;
                    let address = |off| out.add(off).cast::<usize>().read_unaligned();
                    assert_eq!(address(0), context);
                    assert_eq!(address(8), ex);
                    assert_eq!(address(16), context + offset);
                    assert_eq!(address(24), cpu as usize);
                    assert_eq!(out.add(32).cast::<u32>().read_unaligned(), flag);
                    assert_eq!(out.add(36).cast::<u16>().read_unaligned(), machine);
                    assert_eq!(address(40), ex + 8);
                    assert_eq!(
                        (raw[0], raw[39], raw[40], raw[49]),
                        (0xcc, 0xcc, 0xcc, 0xcc)
                    );
                    assert_eq!(buffer, before);
                }
            }
        }
    }

    #[test]
    fn wow64_area_rejects_unknown_machines_without_writing() {
        unsafe {
            let mut raw = [0xccu8; 48];
            let out = raw.as_mut_ptr();
            for machine in [0u16, 0x01c0, 0x01c2, 0xffff] {
                let mut header = [0, machine];
                assert_eq!(
                    RtlWow64GetCpuAreaInfo(header.as_mut_ptr().cast(), 0, out),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                RtlWow64GetCpuAreaInfo(null_mut(), 0, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlWow64GetCpuAreaInfo(usize::MAX as *mut u8, 0, out),
                crate::ntdll::STATUS_ACCESS_VIOLATION
            );
            assert_eq!(raw, [0xcc; 48]);
        }
    }

    #[test]
    fn direct_context_exports_match_their_win64_signatures() {
        // Optimized builds can emit a second copy of an inline function.
        // Check the declared ABI at compile time, then exercise the address
        // actually published in the NTDLL table and by the resolver.
        macro_rules! handler {
            ($name:ident, ($($arg:ty),*) -> $result:ty) => {{
                type Handler = unsafe extern "win64" fn($($arg),*) -> $result;
                let _: Handler = $name;
                let name = stringify!($name);
                let entry = super::super::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert!(!entry.ptr.0.is_null());
                assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0), "{name}");
                std::mem::transmute::<*const (), Handler>(entry.ptr.0)
            }};
        }
        unsafe {
            let enabled = handler!(RtlGetEnabledExtendedFeatures, (u64) -> u64);
            let length = handler!(RtlGetExtendedContextLength, (u32, *mut u32) -> NTSTATUS);
            let length2 = handler!(RtlGetExtendedContextLength2, (u32, *mut u32, u64) -> NTSTATUS);
            let flags = X64 | XSTATE | 2;
            let mut len = 0;
            assert_eq!(enabled(!0), 7);
            assert_eq!(enabled(0x1_0000_0005), 5);
            assert_eq!(length(flags, &mut len), STATUS_SUCCESS);
            assert_eq!(len, 0x66f);
            assert_eq!(length2(flags, &mut len, 3), STATUS_SUCCESS);
            assert_eq!(len, 0x56f);

            let init =
                handler!(RtlInitializeExtendedContext, (LPVOID, u32, *mut *mut u8) -> NTSTATUS);
            let init2 = handler!(RtlInitializeExtendedContext2, (LPVOID, u32, *mut *mut u8, u64) -> NTSTATUS);
            let legacy = handler!(RtlLocateLegacyContext, (*mut u8, *mut u32) -> LPVOID);
            let mut a = Buffer([0x11; 0x700]);
            let mut b = Buffer([0x22; 0x700]);
            let (src, dst) = (a.0.as_mut_ptr(), b.0.as_mut_ptr());
            let (mut src_ex, mut dst_ex) = (null_mut(), null_mut());
            assert_eq!(init(src.cast(), flags, &mut src_ex), STATUS_SUCCESS);
            assert_eq!(init2(dst.cast(), flags, &mut dst_ex, 7), STATUS_SUCCESS);
            assert_eq!(legacy(src_ex, &mut len), src.cast());
            assert_eq!(len, 0x4d0);
            assert_eq!(legacy(dst_ex, null_mut()), dst.cast());

            let locate = handler!(RtlLocateExtendedFeature, (*mut u8, u32, *mut u32) -> LPVOID);
            let locate2 =
                handler!(RtlLocateExtendedFeature2, (*mut u8, u32, *const u8, *mut u32) -> LPVOID);
            let set = handler!(RtlSetExtendedFeaturesMask, (*mut u8, u64) -> ());
            let get = handler!(RtlGetExtendedFeaturesMask, (*mut u8) -> u64);
            let kuser = (crate::teb::KUSER_SHARED_DATA + 0x3d8) as *const u8;
            let avx = locate(src_ex, 2, &mut len).cast::<u8>();
            assert_eq!(avx, xstate(src_ex).add(64));
            assert_eq!(len, 256);
            assert_eq!(locate2(src_ex, 2, kuser, null_mut()), avx.cast());
            avx.write(0xad);
            set(src_ex, 7);
            assert_eq!(get(src_ex), 4);

            let copy = handler!(RtlCopyContext, (*mut u8, u32, *mut u8) -> NTSTATUS);
            let copy_ex = handler!(RtlCopyExtendedContext, (*mut u8, u32, *mut u8) -> NTSTATUS);
            assert_eq!(copy(dst, X64 | 2, src), STATUS_SUCCESS);
            assert_eq!(dst.add(0x78).read(), 0x11);
            assert_eq!(get(dst_ex), 0);
            assert_eq!(copy_ex(dst_ex, flags, src_ex), STATUS_SUCCESS);
            assert_eq!(get(dst_ex), 4);
            assert_eq!(xstate(dst_ex).add(64).read(), 0xad);

            let area = handler!(RtlWow64GetCpuAreaInfo, (*mut u8, u32, *mut u8) -> NTSTATUS);
            let mut cpu = [0u16, 0x8664];
            let mut info = [0u8; 48];
            assert_eq!(
                area(cpu.as_mut_ptr().cast(), 0, info.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(info[32..36], X64.to_le_bytes());
            assert_eq!(info[36..38], 0x8664u16.to_le_bytes());
        }
    }

    #[test]
    fn initialize_context_sets_win64_entry_registers_and_segments() {
        unsafe {
            let _: unsafe extern "win64" fn(
                crate::types::HANDLE,
                *mut u8,
                LPVOID,
                LPVOID,
                LPVOID,
            ) = RtlInitializeContext;
            let mut raw = [0xAAu8; 0x4D0 + 2];
            let odd = raw.as_mut_ptr().add(1);
            RtlInitializeContext(
                null_mut(),
                odd,
                0x1122_3344usize as LPVOID,
                0x5566_7788usize as LPVOID,
                0x0010_0008usize as LPVOID,
            );
            assert_eq!(raw[0], 0xAA);
            assert_eq!(raw[0x4D1], 0xAA);
            assert_eq!(odd.add(0x30).cast::<u32>().read_unaligned(), 0x0010_0007);
            assert_eq!(odd.add(0x34).cast::<u32>().read_unaligned(), 0x1F80);
            assert_eq!(odd.add(0x38).cast::<u16>().read_unaligned(), 0x0033);
            assert_eq!(odd.add(0x42).cast::<u16>().read_unaligned(), 0x002B);
            assert_eq!(odd.add(0x44).cast::<u32>().read_unaligned(), 0x0202);
            assert_eq!(odd.add(0x80).cast::<u64>().read_unaligned(), 0x1122_3344);
            assert_eq!(odd.add(0x98).cast::<u64>().read_unaligned(), 0x000F_FFF8);
            assert_eq!(odd.add(0xF8).cast::<u64>().read_unaligned(), 0x5566_7788);
            // Null pointer is safely ignored.
            RtlInitializeContext(null_mut(), null_mut(), null_mut(), null_mut(), null_mut());
        }
    }
}
