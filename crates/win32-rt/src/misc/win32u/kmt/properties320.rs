//! Guest-local WDDM per-process properties syscalls for `win32u.dll`.
//!
//! # Exports (2)
//! - `NtDxgkSetProperties` (`const D3DKMT_PROPERTIES *`, 40 B read-only packet)
//! - `NtDxgkGetProperties` (`const D3DKMT_PROPERTIES *`, 40 B read-only packet)
//!
//! # Primary references
//! - Windows 11 retail `dxgkrnl.sys` read-only static disassembly
//!   (`reference-62l74852/dxgkrnl.sys`):
//!   - `NtDxgkSetProperties` (RVA `0x286350..0x28691c`, SEH scope `0x286395..0x286772`
//!     -> `0x286772` returning `STATUS_INVALID_PARAMETER` `0xc000_000d`):
//!     - Copies `0x28` (40) bytes read-only from `p`:
//!       - `+0x00` `Type: u32` (`D3DKMT_PROPERTIES_TYPE`)
//!       - `+0x04` `PropertyDataSize: u32` (non-zero; must be `>= required_size`)
//!       - `+0x08` `Flags: u64` (full 64-bit zero check at RVA `0x2863cc`)
//!       - `+0x10` `pPropertyData: *const u8` (non-null; `required_size` bytes read-only)
//!       - `+0x18..+0x28` captured as part of the 40 B packet, otherwise unconstrained
//!     - Accepted types and `required_size`:
//!       - `0` -> `0x10` B, helper RVA `0x28627c` (`[DXGPROCESS+0x40]+0x89`)
//!       - `1` -> `0x10` B, helper RVA `0x1c353c` (`DXGPROCESS+0x210..0x220`, latch `+0x21c`)
//!       - `2` -> `0x10` B, helper RVA `0x287f94` (`DXGPROCESS+0x220..0x230`, latch `+0x22c`)
//!       - `3` -> `0x20` B, helper RVA `0x1c3264` (DWM/DRT-only process gate)
//!       - `5` -> `0x10` B, helper RVA `0x1c3474` (`D3DKMT_PROPERTIES_PROCESS_BOOST_VSYNC_ELIGIBLE`)
//!       - Type `4` and all other types return `STATUS_INVALID_PARAMETER`.
//!   - `NtDxgkGetProperties` (RVA `0x287190..0x287ab3`, SEH scopes `0x2871e7..0x287672`
//!     and `0x287765..0x287794` -> `STATUS_INVALID_PARAMETER` `0xc000_000d`):
//!     - Copies `0x28` (40) bytes read-only from `p`; checks `pPropertyData != NULL`,
//!       `PropertyDataSize != 0`, and 32-bit `Flags == 0` at `+0x08` (RVA `0x287220`,
//!       bytes `+0x0c..+0x10` are padding and ignored).
//!     - Accepted types and `required_size`:
//!       - `0 | 1 | 2 | 5` -> `0x10` B
//!       - `3` -> `0x20` B
//!       - `4` -> `0x58` B (`PresentStatsDwm2`, helper RVA `0x287ac0`; requires
//!         `cbSize = *(u32*)(pPropertyData + 8) >= 0x50` at RVA `0x28774e`)
//!     - Reads `required_size` bytes from `pPropertyData`, dispatches, and writes
//!       `required_size` bytes back to `pPropertyData` (failing with
//!       `STATUS_INVALID_PARAMETER` if `pPropertyData` is not writable).
//!   - `DXGPROCESS` constructor (`0x367f50..0x3681ac`, zero-allocated via `ExAllocatePool2`)
//!     and `DXGPROCESS::Initialize` (`0x3681e0..0x3684b7`):
//!     - Type 0 (`[DXGPROCESS+0x40]+0x89`): starts `0`. `Set` returns
//!       `STATUS_ALREADY_INITIALIZED` (`0xc000_0510`) once non-zero; while `0`,
//!       stores `(data[0] != 0) as u8` (so `Set(0)` succeeds without latching,
//!       and `Set(nonzero)` latches `1`). `Get` writes `0` or `1` to `data[0]`
//!       and preserves `data[1..16]`.
//!     - Type 1 (`DXGPROCESS+0x210..0x220`) and Type 2 (`DXGPROCESS+0x220..0x230`):
//!       independent zero-initialized 16 B slots with write-once latch at byte 12
//!       (`+0x21c` / `+0x22c`). `Set` returns `STATUS_ALREADY_INITIALIZED` if
//!       `slot[12] != 0`; otherwise copies all 16 B from `pPropertyData` and sets
//!       `slot[12] = 1`. `Get` copies all 16 B back to `pPropertyData`.
//!     - Type 3 (`0x1c3264`): requires `(DXGPROCESS+0x198 & 0x1004) != 0`
//!       (DWM or DRT test process), otherwise returns `STATUS_ACCESS_DENIED` (`0xc000_0022`).
//!     - Type 5 (`0x1c3474`, `[DXGPROCESS+0x40]+0x8a`): starts `0` for non-DWM
//!       processes. `Set` requires `data[0] != 0` (otherwise `STATUS_INVALID_PARAMETER`),
//!       sets the byte to `1` idempotently. `Get` writes `0` or `1` to `data[0]`
//!       and preserves `data[1..16]`.
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export names.
//!
//! # Real producers and consumers
//! - `NtDxgkSetProperties` writes process-local guest state for Types `0`, `1`,
//!   `2`, and `5`; `NtDxgkGetProperties` queries the exact stored state back for
//!   each type.
//! - Type `3` enforces the `dxgkrnl.sys` DWM/DRT process gate (`STATUS_ACCESS_DENIED`
//!   for normal guest processes) after packet and `0x20` B buffer validation.
//! - Type `4` (`PresentStatsDwm2`) is rejected on `Set` (`STATUS_INVALID_PARAMETER`)
//!   and returns `STATUS_NOT_SUPPORTED` on `Get` after packet, `0x58` B buffer,
//!   and `cbSize >= 0x50` validation—no fabricated DWM stats or fake clocks.
//!
//! # Documented limits
//! - Process-local guest KMT state only; performs no host GPU/DWM mutations.
//! - Normal guest processes never hold DWM (`0x4`) or DRT (`0x1000`) flags.

use super::*;

const ALREADY_INITIALIZED: NTSTATUS = 0xc000_0510u32 as i32; // STATUS_ALREADY_INITIALIZED

const PROPERTIES_PACKET_SIZE: usize = 0x28;
const PROP_SIZE_16: usize = 0x10;
const PROP_SIZE_PRESENT_DURATION: usize = 0x20;
const PROP_SIZE_PRESENT_STATS_DWM2: usize = 0x58;
const PRESENT_STATS_DWM2_MIN_CBSIZE: u32 = 0x50;
const WRITE_ONCE_FLAG_OFFSET: usize = 0x0c;

const PROP_TYPE_0: u32 = 0;
const PROP_TYPE_1: u32 = 1;
const PROP_TYPE_2: u32 = 2;
const PROP_TYPE_PRESENT_DURATION_PLANE: u32 = 3;
const PROP_TYPE_PRESENT_STATS_DWM2: u32 = 4;
const PROP_TYPE_BOOST_VSYNC_ELIGIBLE: u32 = 5;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ProcessProperties {
    type0_flag: bool,
    type1: [u8; PROP_SIZE_16],
    type2: [u8; PROP_SIZE_16],
    boost_vsync_eligible: bool,
}

fn state() -> MutexGuard<'static, ProcessProperties> {
    static STATE: OnceLock<Mutex<ProcessProperties>> = OnceLock::new();
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn set_required_size(prop_type: u32) -> Result<usize> {
    match prop_type {
        PROP_TYPE_0 | PROP_TYPE_1 | PROP_TYPE_2 | PROP_TYPE_BOOST_VSYNC_ELIGIBLE => {
            Ok(PROP_SIZE_16)
        }
        PROP_TYPE_PRESENT_DURATION_PLANE => Ok(PROP_SIZE_PRESENT_DURATION),
        _ => Err(INVALID),
    }
}

fn get_required_size(prop_type: u32) -> Result<usize> {
    match prop_type {
        PROP_TYPE_0 | PROP_TYPE_1 | PROP_TYPE_2 | PROP_TYPE_BOOST_VSYNC_ELIGIBLE => {
            Ok(PROP_SIZE_16)
        }
        PROP_TYPE_PRESENT_DURATION_PLANE => Ok(PROP_SIZE_PRESENT_DURATION),
        PROP_TYPE_PRESENT_STATS_DWM2 => Ok(PROP_SIZE_PRESENT_STATS_DWM2),
        _ => Err(INVALID),
    }
}

unsafe fn set_properties(p: *const u8) -> Result {
    packet(p, PROPERTIES_PACKET_SIZE, false)?;
    let prop_type = read::<u32>(p, 0);
    let prop_size = read::<u32>(p, 4);
    let flags = read::<u64>(p, 8);
    let data = read::<*const u8>(p, 16);

    if data.is_null() || prop_size == 0 || flags != 0 {
        return Err(INVALID);
    }

    let required = set_required_size(prop_type)?;
    if (prop_size as usize) < required {
        return Err(INVALID);
    }

    // dxgkrnl.sys probes and copies exactly `required` bytes before dispatching
    // to any property handler (so probe faults precede ALREADY_INITIALIZED / ACCESS_DENIED).
    packet(data, required, false)?;

    match prop_type {
        PROP_TYPE_0 => {
            let value = read::<u8>(data, 0) != 0;
            let mut props = state();
            if props.type0_flag {
                return Err(ALREADY_INITIALIZED);
            }
            props.type0_flag = value;
            Ok(())
        }
        PROP_TYPE_1 => {
            let mut payload = read::<[u8; PROP_SIZE_16]>(data, 0);
            let mut props = state();
            if props.type1[WRITE_ONCE_FLAG_OFFSET] != 0 {
                return Err(ALREADY_INITIALIZED);
            }
            payload[WRITE_ONCE_FLAG_OFFSET] = 1;
            props.type1 = payload;
            Ok(())
        }
        PROP_TYPE_2 => {
            let mut payload = read::<[u8; PROP_SIZE_16]>(data, 0);
            let mut props = state();
            if props.type2[WRITE_ONCE_FLAG_OFFSET] != 0 {
                return Err(ALREADY_INITIALIZED);
            }
            payload[WRITE_ONCE_FLAG_OFFSET] = 1;
            props.type2 = payload;
            Ok(())
        }
        PROP_TYPE_PRESENT_DURATION_PLANE => {
            // dxgkrnl.sys RVA 0x1c32e0: requires DWM (0x4) or DRT (0x1000) process bit.
            Err(ACCESS_DENIED)
        }
        PROP_TYPE_BOOST_VSYNC_ELIGIBLE => {
            if read::<u8>(data, 0) == 0 {
                return Err(INVALID);
            }
            state().boost_vsync_eligible = true;
            Ok(())
        }
        _ => Err(INVALID),
    }
}

unsafe fn get_properties(p: *const u8) -> Result {
    packet(p, PROPERTIES_PACKET_SIZE, false)?;
    let prop_type = read::<u32>(p, 0);
    let prop_size = read::<u32>(p, 4);
    // dxgkrnl.sys RVA 0x287220 checks 32-bit Flags at +0x08 (bytes +0x0c..+0x10 are padding).
    let flags = read::<u32>(p, 8);
    let data = read::<*mut u8>(p, 16);

    if data.is_null() || prop_size == 0 || flags != 0 {
        return Err(INVALID);
    }

    let required = get_required_size(prop_type)?;
    if (prop_size as usize) < required {
        return Err(INVALID);
    }

    // dxgkrnl.sys first reads `required` bytes from `data`.
    packet(data, required, false)?;

    if prop_type == PROP_TYPE_PRESENT_STATS_DWM2 {
        // RVA 0x28774e: cbSize at +0x08 must be >= 0x50 before dispatching/writeback.
        if read::<u32>(data, 8) < PRESENT_STATS_DWM2_MIN_CBSIZE {
            return Err(INVALID);
        }
        packet(data, required, true)?;
        return Err(unsupported("PresentStatsDwm2"));
    }

    // All remaining types write `required` bytes back to `data` (SEH -> STATUS_INVALID_PARAMETER).
    packet(data, required, true)?;

    match prop_type {
        PROP_TYPE_0 => {
            let value = state().type0_flag as u8;
            write(data, 0, value);
            Ok(())
        }
        PROP_TYPE_1 => {
            let payload = state().type1;
            write(data, 0, payload);
            Ok(())
        }
        PROP_TYPE_2 => {
            let payload = state().type2;
            write(data, 0, payload);
            Ok(())
        }
        PROP_TYPE_PRESENT_DURATION_PLANE => {
            // dxgkrnl.sys RVA 0x1c32e0: requires DWM (0x4) or DRT (0x1000) process bit.
            Err(ACCESS_DENIED)
        }
        PROP_TYPE_BOOST_VSYNC_ELIGIBLE => {
            let value = state().boost_vsync_eligible as u8;
            write(data, 0, value);
            Ok(())
        }
        _ => Err(INVALID),
    }
}

pub unsafe extern "win64" fn NtDxgkSetProperties(p: *const u8) -> NTSTATUS {
    status(set_properties(p))
}

pub unsafe extern "win64" fn NtDxgkGetProperties(p: *const u8) -> NTSTATUS {
    status(get_properties(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::teb;
    use std::ptr::{null, null_mut};

    const PAGE_STRIDE: usize = 0x4000;

    struct PropertiesStateGuard {
        _serial: MutexGuard<'static, ()>,
        saved: ProcessProperties,
    }

    impl PropertiesStateGuard {
        fn new() -> Self {
            let serial = crate::user32::TEST_SERIAL
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut props = state();
            let saved = *props;
            *props = ProcessProperties::default();
            drop(props);
            Self {
                _serial: serial,
                saved,
            }
        }

        fn reset(&self) {
            *state() = ProcessProperties::default();
        }
    }

    impl Drop for PropertiesStateGuard {
        fn drop(&mut self) {
            *state() = self.saved;
        }
    }

    unsafe fn fill_packet(
        dst: *mut u8,
        prop_type: u32,
        prop_size: u32,
        flags: u64,
        data: *const u8,
        reserved0: u64,
        reserved1: u64,
    ) {
        write(dst, 0, prop_type);
        write(dst, 4, prop_size);
        write(dst, 8, flags);
        write(dst, 16, data as usize as u64);
        write(dst, 24, reserved0);
        write(dst, 32, reserved1);
    }

    unsafe fn call_set_unaligned(
        prop_type: u32,
        prop_size: u32,
        flags: u64,
        data: *const u8,
    ) -> NTSTATUS {
        let mut raw = [0x5au8; PROPERTIES_PACKET_SIZE + 2];
        let p = raw.as_mut_ptr().add(1);
        fill_packet(
            p,
            prop_type,
            prop_size,
            flags,
            data,
            0x1122_3344_5566_7788,
            0x99aa_bbcc_ddee_ff00,
        );
        let st = NtDxgkSetProperties(p);
        assert_eq!((raw[0], raw[PROPERTIES_PACKET_SIZE + 1]), (0x5a, 0x5a));
        st
    }

    unsafe fn call_get_unaligned(
        prop_type: u32,
        prop_size: u32,
        flags: u64,
        data: *mut u8,
    ) -> NTSTATUS {
        let mut raw = [0x5au8; PROPERTIES_PACKET_SIZE + 2];
        let p = raw.as_mut_ptr().add(1);
        fill_packet(
            p,
            prop_type,
            prop_size,
            flags,
            data,
            0xdead_beef_cafe_babe,
            0x0123_4567_89ab_cdef,
        );
        let st = NtDxgkGetProperties(p);
        assert_eq!((raw[0], raw[PROPERTIES_PACKET_SIZE + 1]), (0x5a, 0x5a));
        st
    }

    #[test]
    fn properties_types_state_machines_and_validation() {
        let guard = PropertiesStateGuard::new();
        unsafe {
            teb::set_last_error(0x3201);

            // 1. Null and low packet pointers fail with STATUS_INVALID_PARAMETER.
            assert_eq!(NtDxgkSetProperties(null()), INVALID);
            assert_eq!(NtDxgkGetProperties(null()), INVALID);
            assert_eq!(NtDxgkSetProperties(0x1000usize as *const u8), INVALID);
            assert_eq!(NtDxgkGetProperties(0x1000usize as *const u8), INVALID);

            // 2. Field validation: null data, zero size, undersized, invalid flags, unknown types.
            let mut scratch_raw = [0xc3u8; 98];
            let scratch = scratch_raw.as_mut_ptr().add(1);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 0, null()), INVALID);
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 16, 0, null_mut()), INVALID);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 0, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 0, 0, scratch), INVALID);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 15, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 15, 0, scratch), INVALID);
            assert_eq!(call_set_unaligned(PROP_TYPE_1, 15, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 15, 0, scratch), INVALID);
            assert_eq!(call_set_unaligned(PROP_TYPE_2, 15, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(PROP_TYPE_2, 15, 0, scratch), INVALID);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 31, 0, scratch),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 31, 0, scratch),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_STATS_DWM2, 0x57, 0, scratch),
                INVALID
            );
            assert_eq!(
                call_set_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 15, 0, scratch),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 15, 0, scratch),
                INVALID
            );

            // Flags asymmetry verified against dxgkrnl.sys RVA 0x2863cc (64-bit) vs 0x287220 (32-bit).
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 1, scratch), INVALID);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_0, 16, 1u64 << 32, scratch),
                INVALID
            );
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 16, 1, scratch), INVALID);
            // High 32 bits at +0x0c..+0x10 are ignored by NtDxgkGetProperties.
            write(scratch, 0, 0xa5u8);
            assert_eq!(
                call_get_unaligned(PROP_TYPE_0, 16, 0xfeed_faceu64 << 32, scratch),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u8>(scratch, 0), 0);
            assert_eq!(read::<[u8; 15]>(scratch, 1), [0xc3u8; 15]);

            // Unknown types and Set on Type 4 fail with STATUS_INVALID_PARAMETER.
            assert_eq!(
                call_set_unaligned(PROP_TYPE_PRESENT_STATS_DWM2, 0x58, 0, scratch),
                INVALID
            );
            assert_eq!(call_set_unaligned(6, 16, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(6, 16, 0, scratch), INVALID);
            assert_eq!(call_set_unaligned(u32::MAX, 16, 0, scratch), INVALID);
            assert_eq!(call_get_unaligned(u32::MAX, 16, 0, scratch), INVALID);

            // 3. Type 0 (RVA 0x28627c): 0 -> Set(0) stays 0 & writable -> Set(nonzero) latches 1.
            let mut buf_raw = [0x5au8; 34];
            let buf = buf_raw.as_mut_ptr().add(1);
            for i in 0..32 {
                write(buf, i, 0xc3u8);
            }
            write(buf, 0, 0x00u8);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 0, buf), STATUS_SUCCESS);
            write(buf, 0, 0xa5u8);
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 32, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<u8>(buf, 0), 0);
            assert_eq!(read::<[u8; 15]>(buf, 1), [0xc3u8; 15]);
            assert_eq!(read::<[u8; 16]>(buf, 16), [0xc3u8; 16]);
            assert_eq!((buf_raw[0], buf_raw[33]), (0x5a, 0x5a));

            // Second Set(0) still succeeds while latched value is 0.
            write(buf, 0, 0x00u8);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 0, buf), STATUS_SUCCESS);

            // Non-zero byte normalizes to 1 and latches.
            write(buf, 0, 0x7fu8);
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 0, buf), STATUS_SUCCESS);
            write(buf, 0, 0x00u8);
            assert_eq!(call_get_unaligned(PROP_TYPE_0, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<u8>(buf, 0), 1);
            assert_eq!(read::<[u8; 15]>(buf, 1), [0xc3u8; 15]);

            // Further Sets on Type 0 fail with STATUS_ALREADY_INITIALIZED (0xc0000510).
            write(buf, 0, 0x00u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_0, 16, 0, buf),
                ALREADY_INITIALIZED
            );
            write(buf, 0, 0x01u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_0, 16, 0, buf),
                ALREADY_INITIALIZED
            );
            // Pointer validation precedes ALREADY_INITIALIZED.
            assert_eq!(call_set_unaligned(PROP_TYPE_0, 16, 0, null()), INVALID);

            // 4. Type 1 (RVA 0x1c353c) and Type 2 (RVA 0x287f94): independent write-once 16 B
            //    slots with byte 12 forced to 1 on first Set.
            for i in 0..32 {
                write(buf, i, 0xe7u8);
            }
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 32, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), [0u8; 16]);
            assert_eq!(read::<[u8; 16]>(buf, 16), [0xe7u8; 16]);

            for i in 0..32 {
                write(buf, i, 0xd1u8);
            }
            assert_eq!(call_get_unaligned(PROP_TYPE_2, 32, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), [0u8; 16]);
            assert_eq!(read::<[u8; 16]>(buf, 16), [0xd1u8; 16]);

            let in1: [u8; 16] = [
                0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0x00, 0xdc,
                0xed, 0xfe,
            ];
            let mut expected1 = in1;
            expected1[WRITE_ONCE_FLAG_OFFSET] = 1;
            write(buf, 0, in1);
            assert_eq!(call_set_unaligned(PROP_TYPE_1, 16, 0, buf), STATUS_SUCCESS);

            // Type 1 reads back with byte 12 == 1; Type 2 remains untouched all-zero.
            write(buf, 0, [0xaau8; 16]);
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), expected1);

            write(buf, 0, [0xbbu8; 16]);
            assert_eq!(call_get_unaligned(PROP_TYPE_2, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), [0u8; 16]);

            // Repeat Set on Type 1 returns ALREADY_INITIALIZED without mutating.
            write(buf, 0, [0x55u8; 16]);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_1, 16, 0, buf),
                ALREADY_INITIALIZED
            );
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), expected1);

            // Type 2 with all zeros still latches byte 12 = 1 and rejects second Set.
            write(buf, 0, [0u8; 16]);
            assert_eq!(call_set_unaligned(PROP_TYPE_2, 16, 0, buf), STATUS_SUCCESS);
            let mut expected2 = [0u8; 16];
            expected2[WRITE_ONCE_FLAG_OFFSET] = 1;
            write(buf, 0, [0xccu8; 16]);
            assert_eq!(call_get_unaligned(PROP_TYPE_2, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), expected2);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_2, 16, 0, buf),
                ALREADY_INITIALIZED
            );
            assert_eq!(call_get_unaligned(PROP_TYPE_2, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), expected2);

            // Reset and verify non-zero caller byte 12 (e.g. 0x42) is normalized to 0x01.
            guard.reset();
            let mut in1_nz = in1;
            in1_nz[WRITE_ONCE_FLAG_OFFSET] = 0x42;
            write(buf, 0, in1_nz);
            assert_eq!(call_set_unaligned(PROP_TYPE_1, 16, 0, buf), STATUS_SUCCESS);
            write(buf, 0, [0u8; 16]);
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 16, 0, buf), STATUS_SUCCESS);
            assert_eq!(read::<[u8; 16]>(buf, 0), expected1);

            // 5. Type 3 (RVA 0x1c3264): DWM/DRT process gate returns STATUS_ACCESS_DENIED.
            let mut dur_raw = [0x33u8; 34];
            let dur = dur_raw.as_mut_ptr().add(1);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 32, 0, dur),
                ACCESS_DENIED
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 32, 0, dur),
                ACCESS_DENIED
            );
            assert_eq!(read::<[u8; 32]>(dur, 0), [0x33u8; 32]);
            assert_eq!((dur_raw[0], dur_raw[33]), (0x33, 0x33));

            // 6. Type 4 (PresentStatsDwm2, RVA 0x287ac0): Get-only; cbSize < 0x50 -> INVALID,
            //    cbSize >= 0x50 -> STATUS_NOT_SUPPORTED (no unsourced DWM stats / fake clocks).
            let mut dwm_raw = [0x44u8; PROP_SIZE_PRESENT_STATS_DWM2 + 2];
            let dwm = dwm_raw.as_mut_ptr().add(1);
            write(dwm, 8, 0x4fu32);
            assert_eq!(
                call_get_unaligned(
                    PROP_TYPE_PRESENT_STATS_DWM2,
                    PROP_SIZE_PRESENT_STATS_DWM2 as u32,
                    0,
                    dwm
                ),
                INVALID
            );
            write(dwm, 8, PRESENT_STATS_DWM2_MIN_CBSIZE);
            assert_eq!(
                call_get_unaligned(
                    PROP_TYPE_PRESENT_STATS_DWM2,
                    PROP_SIZE_PRESENT_STATS_DWM2 as u32,
                    0,
                    dwm
                ),
                UNSUPPORTED
            );
            assert_eq!(read::<u32>(dwm, 8), PRESENT_STATS_DWM2_MIN_CBSIZE);
            assert_eq!(
                (dwm_raw[0], dwm_raw[PROP_SIZE_PRESENT_STATS_DWM2 + 1]),
                (0x44, 0x44)
            );

            // 7. Type 5 (BoostVsyncEligible, RVA 0x1c3474): FALSE rejected with INVALID,
            //    TRUE idempotent, Get writes only byte 0 and preserves bytes 1..16.
            for i in 0..32 {
                write(buf, i, 0xb2u8);
            }
            assert_eq!(
                call_get_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 32, 0, buf),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u8>(buf, 0), 0);
            assert_eq!(read::<[u8; 15]>(buf, 1), [0xb2u8; 15]);
            assert_eq!(read::<[u8; 16]>(buf, 16), [0xb2u8; 16]);

            write(buf, 0, 0x00u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                INVALID
            );
            write(buf, 0, 0x55u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                STATUS_SUCCESS
            );
            write(buf, 0, 0x00u8);
            assert_eq!(
                call_get_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u8>(buf, 0), 1);
            assert_eq!(read::<[u8; 15]>(buf, 1), [0xb2u8; 15]);

            // Repeat TRUE is idempotent; FALSE still returns INVALID and leaves value 1.
            write(buf, 0, 0x01u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                STATUS_SUCCESS
            );
            write(buf, 0, 0x00u8);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_BOOST_VSYNC_ELIGIBLE, 16, 0, buf),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u8>(buf, 0), 1);

            assert_eq!(teb::last_error(), 0x3201);
        }
    }

    #[test]
    fn properties_16k_guard_page_and_protection_boundaries() {
        let _guard = PropertiesStateGuard::new();
        unsafe {
            teb::set_last_error(0x3202);

            // Region A: 16 KiB PAGE_READONLY followed by 16 KiB PAGE_NOACCESS.
            let ro_pages = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro_pages.is_null());
            let ro_guard = ro_pages.add(PAGE_STRIDE);

            // Region B: 16 KiB PAGE_READWRITE followed by 16 KiB PAGE_NOACCESS.
            let rw_pages = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!rw_pages.is_null());
            let rw_guard = rw_pages.add(PAGE_STRIDE);

            // Populate payloads at the exact trailing edge of ro_pages before flipping to READONLY.
            let ro_data16 = ro_pages.add(PAGE_STRIDE - PROP_SIZE_16);
            let ro_data16_straddle = ro_pages.add(PAGE_STRIDE - PROP_SIZE_16 + 1);
            let ro_data32 = ro_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_DURATION);
            let ro_data32_straddle = ro_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_DURATION + 1);
            let ro_data88 = ro_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_STATS_DWM2);
            let ro_pkt_set = ro_pages.add(PAGE_STRIDE - PROPERTIES_PACKET_SIZE);
            let ro_pkt_straddle = ro_pages.add(PAGE_STRIDE - PROPERTIES_PACKET_SIZE + 1);
            let ro_pkt_get = ro_pages.add(0x100);

            let rw_data16 = rw_pages.add(PAGE_STRIDE - PROP_SIZE_16);
            let rw_data16_straddle = rw_pages.add(PAGE_STRIDE - PROP_SIZE_16 + 1);
            let rw_data32 = rw_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_DURATION);
            let rw_data32_straddle = rw_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_DURATION + 1);
            let rw_data88 = rw_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_STATS_DWM2);
            let rw_data88_straddle = rw_pages.add(PAGE_STRIDE - PROP_SIZE_PRESENT_STATS_DWM2 + 1);

            // Separate payload for Type 1 at offset 0x200 in ro_pages and Type 0 at trailing 16 B.
            let ro_t1_payload = ro_pages.add(0x200);
            let t1_bytes: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 14, 15, 16];
            write(ro_t1_payload, 0, t1_bytes);

            // Place cbSize = 0x50 at ro_data88 + 8 for READONLY GetProperties(Type 4) test.
            write(ro_data88, 8, PRESENT_STATS_DWM2_MIN_CBSIZE);
            // Place a 40 B SetProperties(Type 1) packet right at PAGE_STRIDE - 40.
            // Its trailing 16 B (Reserved0/Reserved1) sit at ro_data16 and double as
            // the non-zero read-only boundary payload for Type 2 below.
            let t2_lo: u64 = 0x8877_6655_4433_2211;
            let t2_hi: u64 = 0xff00_eedd_ccbb_aa99;
            fill_packet(ro_pkt_set, PROP_TYPE_1, 64, 0, ro_t1_payload, t2_lo, t2_hi);
            // Place a 40 B GetProperties(Type 1) packet in READONLY page pointing to rw_data16.
            fill_packet(ro_pkt_get, PROP_TYPE_1, 64, 0, rw_data16, 0, 0);

            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    ro_pages.cast(),
                    PAGE_STRIDE,
                    memory::PAGE_READONLY,
                    &mut old_prot
                ),
                0
            );
            assert_ne!(
                memory::VirtualProtect(
                    ro_guard.cast(),
                    PAGE_STRIDE,
                    memory::PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            assert_ne!(
                memory::VirtualProtect(
                    rw_guard.cast(),
                    PAGE_STRIDE,
                    memory::PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            // Guard-page and straddling packets fail with STATUS_INVALID_PARAMETER.
            assert_eq!(NtDxgkSetProperties(ro_guard), INVALID);
            assert_eq!(NtDxgkGetProperties(ro_guard), INVALID);
            assert_eq!(NtDxgkSetProperties(ro_pkt_straddle), INVALID);
            assert_eq!(NtDxgkGetProperties(ro_pkt_straddle), INVALID);

            // Exact 40 B READONLY packet at PAGE_STRIDE - 40 succeeds for SetProperties(Type 1).
            assert_eq!(NtDxgkSetProperties(ro_pkt_set), STATUS_SUCCESS);
            // READONLY packet for GetProperties(Type 1) with oversized PropertyDataSize=64
            // writing exact trailing 16 B of rw_pages succeeds (never touches rw_guard).
            assert_eq!(NtDxgkGetProperties(ro_pkt_get), STATUS_SUCCESS);
            let mut expected_t1 = t1_bytes;
            expected_t1[WRITE_ONCE_FLAG_OFFSET] = 1;
            assert_eq!(read::<[u8; 16]>(rw_data16, 0), expected_t1);

            // GetProperties rejects PAGE_READONLY output buffer and guard-straddling buffer.
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 16, 0, ro_data16), INVALID);
            assert_eq!(
                call_get_unaligned(PROP_TYPE_1, 16, 0, rw_data16_straddle),
                INVALID
            );
            assert_eq!(call_get_unaligned(PROP_TYPE_1, 16, 0, rw_guard), INVALID);

            // SetProperties(Type 2) from exact trailing 16 B of PAGE_READONLY with oversized
            // PropertyDataSize=64 succeeds; 1 byte further (straddling ro_guard) fails.
            assert_eq!(
                call_set_unaligned(PROP_TYPE_2, 64, 0, ro_data16_straddle),
                INVALID
            );
            assert_eq!(call_set_unaligned(PROP_TYPE_2, 64, 0, ro_guard), INVALID);
            assert_eq!(
                call_set_unaligned(PROP_TYPE_2, 64, 0, ro_data16),
                STATUS_SUCCESS
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_2, 64, 0, rw_data16),
                STATUS_SUCCESS
            );
            let mut expected_t2 = [0u8; 16];
            expected_t2[..8].copy_from_slice(&t2_lo.to_le_bytes());
            expected_t2[8..].copy_from_slice(&t2_hi.to_le_bytes());
            expected_t2[WRITE_ONCE_FLAG_OFFSET] = 1;
            assert_eq!(read::<[u8; 16]>(rw_data16, 0), expected_t2);
            // Already-initialized Type 2 still probes guard page first -> INVALID.
            assert_eq!(
                call_set_unaligned(PROP_TYPE_2, 16, 0, ro_data16_straddle),
                INVALID
            );
            assert_eq!(
                call_set_unaligned(PROP_TYPE_2, 16, 0, ro_data16),
                ALREADY_INITIALIZED
            );

            // Type 3 exact 32 B boundaries + PAGE_READONLY Get check.
            assert_eq!(
                call_set_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 64, 0, ro_data32_straddle),
                INVALID
            );
            assert_eq!(
                call_set_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 64, 0, ro_data32),
                ACCESS_DENIED
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 64, 0, ro_data32),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 64, 0, rw_data32_straddle),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_DURATION_PLANE, 64, 0, rw_data32),
                ACCESS_DENIED
            );

            // Type 4 exact 88 B boundaries + PAGE_READONLY Get check.
            write(rw_data88, 8, PRESENT_STATS_DWM2_MIN_CBSIZE);
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_STATS_DWM2, 0x80, 0, ro_data88),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_STATS_DWM2, 0x80, 0, rw_data88_straddle),
                INVALID
            );
            assert_eq!(
                call_get_unaligned(PROP_TYPE_PRESENT_STATS_DWM2, 0x80, 0, rw_data88),
                UNSUPPORTED
            );

            assert_eq!(teb::last_error(), 0x3202);
            assert_ne!(
                memory::VirtualFree(ro_pages.cast(), 0, memory::MEM_RELEASE),
                0
            );
            assert_ne!(
                memory::VirtualFree(rw_pages.cast(), 0, memory::MEM_RELEASE),
                0
            );
        }
    }
}
