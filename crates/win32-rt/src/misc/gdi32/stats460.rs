//! Guest-local Win64 `win32u.dll!NtGdiGetStats` implementation matching
//! positively active historical Microsoft AMD64 Windows 7 / Windows 10 TH1-TH2
//! kernel behavior for `GS_NUM_OBJS_ALL` (selector `0`) and selectors `1..=4`.
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtGdiGetStats(h_process: HANDLE, i_index: i32, i_pid_type: i32, p_results: *mut u8, cj_result_size: u32) -> NTSTATUS`
//!   - Authority gate: reads `ntdll!RtlGetNtGlobalFlags()` (`PEB->NtGlobalFlag`
//!     at `PEB+0xbc`) and tests `FLG_POOL_ENABLE_TAGGING` (`0x0000_0400`, bit 10).
//!     When clear, starts with `STATUS_ACCESS_DENIED` (`0xC000_0022`).
//!   - Validation precedence (before probing `p_results`, preserving `TEB.LastErrorValue`):
//!     - `i_index < 0 || i_index > 4` -> `STATUS_NOT_IMPLEMENTED` (`0xC000_0002`,
//!       overwriting `STATUS_ACCESS_DENIED`).
//!     - `i_index == 0 && cj_result_size < 0x7c` (124 bytes = `31 * sizeof(u32)`,
//!       `MAX_TYPE = 0x1F`) -> `STATUS_BUFFER_TOO_SMALL` (`0xC000_0023`,
//!       overwriting `STATUS_ACCESS_DENIED`).
//!     - Otherwise if `FLG_POOL_ENABLE_TAGGING` is clear -> `STATUS_ACCESS_DENIED`
//!       without probing `p_results`.
//!   - Output probe: validates the full `[p_results, p_results + cj_result_size)`
//!     range for write with alignment `1` (matching `ntoskrnl!ProbeForWrite`,
//!     which accepts `cj_result_size == 0` regardless of pointer); unwritable,
//!     null (when `cj_result_size > 0`), or overflowing buffers return
//!     `STATUS_ACCESS_VIOLATION` (`0xC000_0005`) without mutating guest memory.
//!   - Selectors `1..=4` (`GS_HANDOBJ_CURRENT`, `GS_HANDOBJ_MAX`,
//!     `GS_HANDOBJ_ALLOC`, `GS_LOOKASIDE_INFO`): return `STATUS_SUCCESS` after
//!     the authority gate and write probe without modifying `p_results`.
//!   - Selector `0` (`GS_NUM_OBJS_ALL`):
//!     - Computes `target_owner`: when `i_pid_type == OBJECT_OWNER_CURRENT`
//!       (`0x8000_0002u32 as i32`), uses `(h_process as usize as u32) & !3`
//!       (raw PID cast to `HANDLE`, no `ObReferenceObjectByHandle`); otherwise
//!       uses `i_pid_type as u32`.
//!     - Matches `target_owner == 1` (all owners: current-process live objects
//!       plus public stock objects), `target_owner == 0` (`OBJECT_OWNER_PUBLIC`:
//!       the 21 public stock objects in `gahStockObjects[0..=21]` excluding
//!       unused slot `9`), or `target_owner == (GetCurrentProcessId() & !3)`
//!       (current-process live objects in `gdi32::objs()`). Any other value
//!       (foreign PIDs, `OBJECT_OWNER_NONE = 0x8000_0000`, or odd values `!= 1`)
//!       matches zero entries.
//!     - Increments (never pre-zeros) the 31 `u32` buckets in `p_results` using
//!       unaligned checked reads/writes, indexed by kernel `_ENTRY.Objt` (`+0x0e`):
//!       `1` (`DC_TYPE`), `4` (`RGN_TYPE`), `5` (`SURF_TYPE`), `6` (`CLIENTOBJ_TYPE`),
//!       `8` (`PAL_TYPE`), `9` (`ICMLCS_TYPE`), `10` (`LFONT_TYPE`), `16`
//!       (`BRUSH_TYPE`: brushes, pens, and extended pens), and `21` (`META_TYPE`:
//!       server metafiles).
//!
//! # Primary factual binary & PDB evidence (official Microsoft retail AMD64 builds)
//! - Windows 7 RTM `6.1.7600.16385` `win32k.sys` (timestamp `4a5bc5e0`,
//!   SizeOfImage `0x30f000`, `win32k.pdb` `A9F6403F14074E9D8A07D0AA6F0C1CFF2`):
//!   `NtGdiGetStats` (`0x221060..0x221179`): calls `__imp_RtlGetNtGlobalFlags`
//!   (`0x221084`), `bt eax, 0xa` -> `0xc0000022` (`0x221091..0x221095`), checks
//!   `iIndex` in `0..=4` else `0xc0000002` (`0x221098..0x2210b0`), checks
//!   `cjResultSize < 0x7c` -> `0xc0000023` for `iIndex == 0` (`0x2210b5..0x2210c1`),
//!   calls `__imp_ProbeForWrite(pResults, cjResultSize, 1)` (`0x2210cc..0x2210d7`,
//!   `__except -> 0xc0000005` at `0x221154`), resolves `target_owner` via
//!   `cmp r12d, 0x80000002; and esi, 0xfffffffc` (`0x2210f5..0x221103`), walks
//!   `gpentHmgr[0..gcMaxHmgr]` (`24`-byte `_ENTRY`), checks `esi == 1` or
//!   `(entry+8) & ~1 == esi` (`0x22111f..0x22112e`), and executes
//!   `movzx eax, byte ptr [entry+0xe]; inc dword ptr [pResults + rax*4]`
//!   (`0x22113f..0x221145`).
//! - Windows 10 TH1 `10.0.10240.18158` `win32kbase.sys` (timestamp `5c7f6bb1`,
//!   SizeOfImage `0x160000`, `win32kbase.pdb` `1140C32B87634271973CB98B54EC7D6F1`,
//!   `NtGdiGetStats` `0x0b6c30..0x0b6d38`) and Windows 10 TH2 `10.0.10586.1417`
//!   `win32kbase.sys` (timestamp `5a7e88ed`, SizeOfImage `0x161000`,
//!   `win32kbase.pdb` `5F93B627EBDA464B8B7816015A9759001`, `NtGdiGetStats`
//!   `0x0b6770..0x0b6878`): identical authority gate, validation precedence,
//!   alignment-1 `ProbeForWrite`, owner filter, and additive `inc dword ptr
//!   [r15 + rax*4]` loop.
//! - Regression boundary: Windows 10 RS1 `10.0.14393.3659` (`win32kbase`
//!   `0x0c5300`), `15063` (`0x0ed8d0`), `17763` (`0x111f80`), `19041`
//!   (`0x1547e0`), and Windows 11 `10.0.26100.863` (`0x1dbfc0`) refactored the
//!   loop to `GdiHandleManager::GetNextEntryIndex` and replaced the selector `0`
//!   increment body with `mov ebx, 0xc0000002` (`STATUS_NOT_IMPLEMENTED`).
//! - Verified `_ENTRY.Objt` (`+0x0e`) type numbers in Windows 10 `10.0.10240`
//!   `win32kbase.sys` / `win32kfull.sys`:
//!   - `1` (`DC_TYPE`): `DCMEMOBJ::DCMEMOBJ` (`0x088634`, `mov dl, 1; call HmgAlloc`)
//!   - `4` (`RGN_TYPE`): `GreCreateRectRgn` (`0x05f2ec`, `mov byte [rsp+0x20], 4`)
//!   - `5` (`SURF_TYPE`): `SURFMEM::bCreateDIB` (`0x0b5d27`, `mov edx, 5`)
//!   - `6` (`CLIENTOBJ_TYPE`): `NtGdiCreateClientObj` (`win32kfull` `0x0f184b`, `mov r8b, 6`)
//!   - `8` (`PAL_TYPE`): `GreSetPaletteOwner` (`0x05e45f`, `mov r8b, 8`)
//!   - `9` (`ICMLCS_TYPE`): `GreCreateColorSpace` (`0x078c7f`, `mov byte [rsp+0x20], 9`)
//!   - `10` (`LFONT_TYPE`): `hfontCreate` (`win32kfull` `0x027189`, `mov r8b, 0xa`)
//!   - `16` (`BRUSH_TYPE`): `BRUSHMEMOBJ::BRUSHMEMOBJ` (`0x05cc29`, `0x10`);
//!     `GreExtCreatePen` (`win32kfull` `0x0ddbbf`) allocates via `hCreateSolidBrushInternal`
//!     and calls `HmgModifyHandleType` (`0x017f50`, updates `FullUnique` at `+0x0c` only,
//!     leaving `Objt` at `+0x0e` equal to `0x10`)
//!   - `21` (`META_TYPE`): `NtGdiCreateServerMetaFile` (`win32kfull` `0x2b174c`, `mov dl, 0x15`)
//! - Verified `ProbeForWrite` (`ntoskrnl.exe` `10.0.10240.17914` RVA `0x450680`):
//!   returns immediately when `Length == 0` (`test rdx, rdx; je ret`).
//! - Verified stock object table (`GreGetStockObject`, `win32kbase` `0x00ec50..0x00ec9c`):
//!   `gahStockObjects[0..=21]` (21 entries excluding unused index `9`), owned by
//!   `OBJECT_OWNER_PUBLIC` (`0`).
//!
//! # Intentionally withheld GDI memory/object syscalls (audited across Win7/10/11)
//! - `NtGdiCreateSessionMappedDIBSection`: absent in Win7 `7600`; in Win10 `10240`
//!   (`win32kfull` `0x13ef30`, `0x13ef89`) and Win11 `26100.863` (`0x1befc0`,
//!   `0x1bf020..0x1bf036`) strictly restricted to `PsGetCurrentProcessId() == gpidLogon`.
//! - `NtGdiUMPDEngFreeUserMem`: Win7 (`0x213830`), Win10 `10240` (`0x2ae690`),
//!   Win11 `26100` (`0x32af50`): frees only kernel `EngAllocUserMem` blocks from
//!   `W32PROCESS+0x58` (no user-mode allocator syscall exists; requires kernel
//!   UMPD printer-driver callback host).
//! - `NtGdiDisableUMPDSandboxing` (`win32kfull` `26100` `0x26f280`: constant `1`),
//!   `NtGdiSetUMPDSandboxState` (`26100` `0x32af10`: write-only `W32PROCESS+0x108`
//!   returning `0`), `NtGdiGetDhpdev` (`7600` `0x21346c`, `10240` `0x2adc50`,
//!   `26100` `0x32aa00`: requires kernel UMPD `HDEV` via `ValidUmpdHdev`),
//!   `NtGdiUnloadPrinterDriver` (`7600` `0x1e2f74`, `10240` `0x008ca0`, `26100`
//!   `0x20f9d0`: constant `0`), and `NtGdiFullscreenControl` (`7600` `0x1b92e8`,
//!   `10240` `0x21e270`, `26100` `0x298710`: constant `0xc0000001`).
//!
//! # Lock ordering
//! Checks `RtlGetNtGlobalFlags()` and probes guest memory before acquiring
//! `gdi32::objs()`. Computes `[u32; MAX_TYPE]` counts under `objs()`, drops the
//! lock, and performs unaligned guest writes lock-free. Never mutates
//! `TEB.LastErrorValue`.

use super::{guest_buffer, objs, Obj};
use crate::kernel32::process::GetCurrentProcessId;
use crate::ntdll::RtlGetNtGlobalFlags;
use crate::types::{HANDLE, NTSTATUS};
use std::mem::size_of;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;
const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xC000_0005u32 as i32;
const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023u32 as i32;

const FLG_POOL_ENABLE_TAGGING: u32 = 0x0000_0400;

const GS_NUM_OBJS_ALL: i32 = 0;
const GS_LOOKASIDE_INFO: i32 = 4;

const MAX_TYPE: usize = 31;
const GS_NUM_OBJS_ALL_BYTES: u32 = (MAX_TYPE * size_of::<u32>()) as u32;

const OBJECT_OWNER_PUBLIC: u32 = 0;
const OBJECT_OWNER_ALL: u32 = 1;
const OBJECT_OWNER_CURRENT: u32 = 0x8000_0002;

const OBJT_DC: usize = 1;
const OBJT_RGN: usize = 4;
const OBJT_SURF: usize = 5;
const OBJT_CLIENTOBJ: usize = 6;
const OBJT_PAL: usize = 8;
const OBJT_ICMLCS: usize = 9;
const OBJT_LFONT: usize = 10;
const OBJT_BRUSH: usize = 16;
const OBJT_META: usize = 21;

#[inline]
fn obj_type_index(obj: &Obj) -> usize {
    match obj {
        Obj::Dc(_) => OBJT_DC,
        Obj::Region(_) => OBJT_RGN,
        Obj::Bitmap(_) => OBJT_SURF,
        Obj::Client(_) | Obj::MetaFile(_) | Obj::EnhMetaFile(_) => OBJT_CLIENTOBJ,
        Obj::Palette(_) => OBJT_PAL,
        Obj::ColorSpace(_) => OBJT_ICMLCS,
        Obj::Font(_) => OBJT_LFONT,
        Obj::Brush(_) | Obj::Pen(_) => OBJT_BRUSH,
        Obj::ServerMetaFile(_) => OBJT_META,
    }
}

#[inline]
fn add_public_stock_counts(counts: &mut [u32; MAX_TYPE]) {
    // 21 public stock entries matching gdi32 stock table (indices 0..=21, excluding unused 9):
    // - 1 bitmap (DEFAULT_STOCK_BITMAP = 20)
    // - 1 palette (DEFAULT_PALETTE = 15)
    // - 1 color space (DEFAULT_COLORSPACE = 21)
    // - 7 fonts (10..=14, 16, 17)
    // - 11 brush/pen entries (brushes 0..=5, 18; pens 6..=8, 19)
    counts[OBJT_SURF] = counts[OBJT_SURF].wrapping_add(1);
    counts[OBJT_PAL] = counts[OBJT_PAL].wrapping_add(1);
    counts[OBJT_ICMLCS] = counts[OBJT_ICMLCS].wrapping_add(1);
    counts[OBJT_LFONT] = counts[OBJT_LFONT].wrapping_add(7);
    counts[OBJT_BRUSH] = counts[OBJT_BRUSH].wrapping_add(11);
}

/// Retail Win64 `win32u.dll!NtGdiGetStats` matching active Windows 7 RTM
/// (`6.1.7600.16385` `win32k.sys` `0x221060`) and Windows 10 TH1/TH2
/// (`10.0.10240.18158` `0x0b6c30`, `10.0.10586.1417` `0x0b6770`).
pub unsafe extern "win64" fn NtGdiGetStats(
    h_process: HANDLE,
    i_index: i32,
    i_pid_type: i32,
    p_results: *mut u8,
    cj_result_size: u32,
) -> NTSTATUS {
    let mut status = if (RtlGetNtGlobalFlags() & FLG_POOL_ENABLE_TAGGING) != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_ACCESS_DENIED
    };

    if i_index == GS_NUM_OBJS_ALL {
        if cj_result_size < GS_NUM_OBJS_ALL_BYTES {
            status = STATUS_BUFFER_TOO_SMALL;
        }
    } else if !(1..=GS_LOOKASIDE_INFO).contains(&i_index) {
        status = STATUS_NOT_IMPLEMENTED;
    }

    if status < 0 {
        return status;
    }

    if !guest_buffer(p_results, cj_result_size as usize, true) {
        return STATUS_ACCESS_VIOLATION;
    }

    if i_index != GS_NUM_OBJS_ALL {
        return STATUS_SUCCESS;
    }

    let target_owner = if i_pid_type as u32 == OBJECT_OWNER_CURRENT {
        (h_process as usize as u32) & !3
    } else {
        i_pid_type as u32
    };
    let current_owner = GetCurrentProcessId() & !3;
    let include_all = target_owner == OBJECT_OWNER_ALL;
    let include_public = include_all || target_owner == OBJECT_OWNER_PUBLIC;
    let include_current = include_all || (current_owner != 0 && target_owner == current_owner);

    let mut deltas = [0u32; MAX_TYPE];
    if include_public {
        add_public_stock_counts(&mut deltas);
    }
    if include_current {
        let table = objs().lock().unwrap();
        for obj in table.values() {
            let idx = obj_type_index(obj);
            deltas[idx] = deltas[idx].wrapping_add(1);
        }
    }

    for (idx, &delta) in deltas.iter().enumerate() {
        if delta != 0 {
            let slot = p_results.add(idx * size_of::<u32>()).cast::<u32>();
            let cur = slot.read_unaligned();
            slot.write_unaligned(cur.wrapping_add(delta));
        }
    }

    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::gdi32::{
        create_client_object, create_server_metafile, delete_client_object, CreateColorSpaceW,
        CreateCompatibleBitmap, CreateCompatibleDC, CreateFontIndirectW, CreatePalette, CreatePen,
        CreateRectRgn, CreateSolidBrush, DeleteColorSpace, DeleteDC, DeleteObject,
    };
    use crate::teb;
    use crate::types::TRUE;
    use std::ptr::null_mut;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    const OBJECT_OWNER_NONE: i32 = 0x8000_0000u32 as i32;
    const NTGDI_OBJ_METAFILE: u32 = 0x260000;
    const GDITAG_EMF: u32 = 0x5845_464d;

    struct GlobalFlagGuard {
        saved: u32,
    }

    impl GlobalFlagGuard {
        unsafe fn new(enable_pool_tagging: bool) -> Self {
            let peb = teb::peb();
            let saved: u32 = teb::field(peb, teb::peb_off::NT_GLOBAL_FLAG);
            let next = if enable_pool_tagging {
                saved | FLG_POOL_ENABLE_TAGGING
            } else {
                saved & !FLG_POOL_ENABLE_TAGGING
            };
            teb::set_field(peb, teb::peb_off::NT_GLOBAL_FLAG, next);
            Self { saved }
        }
    }

    impl Drop for GlobalFlagGuard {
        fn drop(&mut self) {
            unsafe {
                teb::set_field(teb::peb(), teb::peb_off::NT_GLOBAL_FLAG, self.saved);
            }
        }
    }

    fn read_counts(buf: &[u8], offset: usize) -> [u32; MAX_TYPE] {
        let mut out = [0u32; MAX_TYPE];
        for (i, slot) in out.iter_mut().enumerate() {
            let start = offset + i * 4;
            *slot = u32::from_le_bytes(buf[start..start + 4].try_into().unwrap());
        }
        out
    }

    fn write_counts(buf: &mut [u8], offset: usize, vals: &[u32; MAX_TYPE]) {
        for (i, &v) in vals.iter().enumerate() {
            let start = offset + i * 4;
            buf[start..start + 4].copy_from_slice(&v.to_le_bytes());
        }
    }

    #[test]
    fn authority_gate_validation_precedence_and_probe() {
        unsafe {
            let owner_pid = GetCurrentProcessId() as usize as HANDLE;
            let current = OBJECT_OWNER_CURRENT as i32;

            // 1. Without FLG_POOL_ENABLE_TAGGING (0x400):
            {
                let _guard = GlobalFlagGuard::new(false);
                teb::set_last_error(0x460);

                // Out-of-range iIndex beats STATUS_ACCESS_DENIED.
                assert_eq!(
                    NtGdiGetStats(owner_pid, -1, current, null_mut(), 0),
                    STATUS_NOT_IMPLEMENTED
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 5, current, null_mut(), 0x7c),
                    STATUS_NOT_IMPLEMENTED
                );

                // Selector 0 short buffer beats STATUS_ACCESS_DENIED.
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, null_mut(), 0x78),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, null_mut(), 0x7b),
                    STATUS_BUFFER_TOO_SMALL
                );

                // Selector 0 >= 0x7c and selectors 1..=4 fail STATUS_ACCESS_DENIED before ProbeForWrite.
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, null_mut(), 0x7c),
                    STATUS_ACCESS_DENIED
                );
                for idx in 1..=4 {
                    assert_eq!(
                        NtGdiGetStats(owner_pid, idx, current, null_mut(), 0x10),
                        STATUS_ACCESS_DENIED
                    );
                }
                assert_eq!(teb::last_error(), 0x460);
            }

            // 2. With FLG_POOL_ENABLE_TAGGING (0x400) enabled:
            {
                let _guard = GlobalFlagGuard::new(true);
                teb::set_last_error(0x461);

                assert_eq!(
                    NtGdiGetStats(owner_pid, -1, current, null_mut(), 0x7c),
                    STATUS_NOT_IMPLEMENTED
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 5, current, null_mut(), 0x7c),
                    STATUS_NOT_IMPLEMENTED
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, null_mut(), 0x7b),
                    STATUS_BUFFER_TOO_SMALL
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, null_mut(), 0x7c),
                    STATUS_ACCESS_VIOLATION
                );

                // Selectors 1..=4: zero-length NULL passes ProbeForWrite; non-zero NULL fails;
                // writable buffer succeeds without mutating bytes.
                let mut sentinel = [0xA5u8; 32];
                for idx in 1..=4 {
                    assert_eq!(
                        NtGdiGetStats(owner_pid, idx, current, null_mut(), 0),
                        STATUS_SUCCESS
                    );
                    assert_eq!(
                        NtGdiGetStats(owner_pid, idx, current, null_mut(), 4),
                        STATUS_ACCESS_VIOLATION
                    );
                    assert_eq!(
                        NtGdiGetStats(
                            owner_pid,
                            idx,
                            current,
                            sentinel.as_mut_ptr(),
                            sentinel.len() as u32
                        ),
                        STATUS_SUCCESS
                    );
                    assert!(sentinel.iter().all(|&b| b == 0xA5));
                }

                // Two-page buffer: page 0 RW, page 1 RO -> spanning cjResultSize must fail
                // STATUS_ACCESS_VIOLATION without modifying page 0.
                let base =
                    VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                        as *mut u8;
                assert!(!base.is_null());
                std::ptr::write_bytes(base, 0x3C, 0x8000);
                let mut old_prot = 0u32;
                assert_eq!(
                    VirtualProtect(
                        base.add(0x4000).cast(),
                        0x4000,
                        PAGE_READONLY,
                        &mut old_prot
                    ),
                    TRUE
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, base.add(0x4000), 0x7c),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(
                    NtGdiGetStats(owner_pid, 0, current, base, 0x4080),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(std::slice::from_raw_parts(base, 0x7c), &[0x3Cu8; 0x7c]);
                assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);

                assert_eq!(teb::last_error(), 0x461);
            }
        }
    }

    #[test]
    fn selector_zero_counts_live_objects_owners_and_unaligned_increments() {
        unsafe {
            let _guard = GlobalFlagGuard::new(true);
            let pid = GetCurrentProcessId();
            let aligned_owner = pid & !3;
            let pid_with_low_bits = (pid | 3) as usize as HANDLE;
            let current = OBJECT_OWNER_CURRENT as i32;

            // Unaligned buffer (offset +1) with guard bytes before and after 0x7c payload.
            let mut raw = [0x5Au8; 140];
            raw[1..1 + 0x7c].fill(0);
            assert_eq!(
                NtGdiGetStats(pid_with_low_bits, 0, current, raw.as_mut_ptr().add(1), 0x7c),
                STATUS_SUCCESS
            );
            assert_eq!(raw[0], 0x5A);
            assert!(raw[1 + 0x7c..].iter().all(|&b| b == 0x5A));
            let baseline = read_counts(&raw, 1);

            // Create one of every live GDI object category (plus brush + pen both in OBJT_BRUSH).
            let dc = CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let rgn = CreateRectRgn(0, 0, 8, 8);
            assert_ne!(rgn, 0);
            let bmp = CreateCompatibleBitmap(dc, 4, 4);
            assert_ne!(bmp, 0);
            let client_obj = create_client_object(NTGDI_OBJ_METAFILE);
            assert_ne!(client_obj, 0);

            let mut logpal = [0u8; 8];
            logpal[0..2].copy_from_slice(&0x0300u16.to_le_bytes());
            logpal[2..4].copy_from_slice(&1u16.to_le_bytes());
            let pal = CreatePalette(logpal.as_ptr());
            assert_ne!(pal, 0);

            let mut lcs = [0u8; 588];
            lcs[0..4].copy_from_slice(&0x5053_4f43u32.to_le_bytes()); // 'PSOC'
            lcs[4..8].copy_from_slice(&0x0400u32.to_le_bytes());
            lcs[8..12].copy_from_slice(&588u32.to_le_bytes());
            lcs[12..16].copy_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB
            lcs[16..20].copy_from_slice(&4u32.to_le_bytes()); // LCS_GM_IMAGES
            let cs = CreateColorSpaceW(lcs.as_ptr());
            assert_ne!(cs, 0);

            let mut lf = [0u8; 92];
            lf[0..4].copy_from_slice(&(-12i32).to_le_bytes());
            let font = CreateFontIndirectW(lf.as_ptr());
            assert_ne!(font, 0);

            let brush = CreateSolidBrush(0x0011_2233);
            assert_ne!(brush, 0);
            let pen = CreatePen(0, 1, 0x0044_5566);
            assert_ne!(pen, 0);

            let payload = [1u8, 2, 3, 4];
            let server_meta =
                create_server_metafile(GDITAG_EMF, payload.len() as u32, payload.as_ptr(), 1, 1, 1);
            assert!(!server_meta.is_null());

            // Pre-seed unaligned output buffer to prove additive (non-zeroing) semantics.
            let mut seeds = [0u32; MAX_TYPE];
            for (i, s) in seeds.iter_mut().enumerate() {
                *s = 100 + i as u32;
            }
            raw.fill(0x5A);
            write_counts(&mut raw, 1, &seeds);

            assert_eq!(
                NtGdiGetStats(pid_with_low_bits, 0, current, raw.as_mut_ptr().add(1), 0x7c),
                STATUS_SUCCESS
            );
            assert_eq!(raw[0], 0x5A);
            assert!(raw[1 + 0x7c..].iter().all(|&b| b == 0x5A));
            let after_seeded = read_counts(&raw, 1);

            let mut expected = baseline;
            expected[OBJT_DC] += 1;
            expected[OBJT_RGN] += 1;
            expected[OBJT_SURF] += 1;
            expected[OBJT_CLIENTOBJ] += 1;
            expected[OBJT_PAL] += 1;
            expected[OBJT_ICMLCS] += 1;
            expected[OBJT_LFONT] += 1;
            expected[OBJT_BRUSH] += 2; // Solid brush + pen share BRUSH_TYPE (0x10)
            expected[OBJT_META] += 1;

            for i in 0..MAX_TYPE {
                assert_eq!(after_seeded[i], seeds[i] + expected[i], "bucket {i}");
            }

            // Direct aligned PID in iPidType (with NULL hProcess) matches current process.
            let mut direct_raw = [0u8; 0x7c];
            assert_eq!(
                NtGdiGetStats(
                    null_mut(),
                    0,
                    aligned_owner as i32,
                    direct_raw.as_mut_ptr(),
                    0x7c
                ),
                STATUS_SUCCESS
            );
            assert_eq!(read_counts(&direct_raw, 0), expected);

            // OBJECT_OWNER_PUBLIC (0) and OBJECT_OWNER_CURRENT with hProcess=1 (& !3 == 0)
            // return the 21 public stock objects.
            let mut pub_raw = [0u8; 0x7c];
            assert_eq!(
                NtGdiGetStats(
                    null_mut(),
                    0,
                    OBJECT_OWNER_PUBLIC as i32,
                    pub_raw.as_mut_ptr(),
                    0x7c
                ),
                STATUS_SUCCESS
            );
            let mut pub_expected = [0u32; MAX_TYPE];
            add_public_stock_counts(&mut pub_expected);
            assert_eq!(read_counts(&pub_raw, 0), pub_expected);

            let mut masked_pub = [0u8; 0x7c];
            assert_eq!(
                NtGdiGetStats(1usize as HANDLE, 0, current, masked_pub.as_mut_ptr(), 0x7c),
                STATUS_SUCCESS
            );
            assert_eq!(read_counts(&masked_pub, 0), pub_expected);

            // OBJECT_OWNER_ALL (1) returns current process + public stock objects.
            let mut all_raw = [0u8; 0x7c];
            assert_eq!(
                NtGdiGetStats(
                    null_mut(),
                    0,
                    OBJECT_OWNER_ALL as i32,
                    all_raw.as_mut_ptr(),
                    0x7c
                ),
                STATUS_SUCCESS
            );
            let all_counts = read_counts(&all_raw, 0);
            for i in 0..MAX_TYPE {
                assert_eq!(
                    all_counts[i],
                    expected[i] + pub_expected[i],
                    "all bucket {i}"
                );
            }

            // Foreign PID, OBJECT_OWNER_NONE, and odd non-1 iPidType add nothing.
            let foreign = aligned_owner.wrapping_add(4) as usize as HANDLE;
            for (hp, pt) in [
                (foreign, current),
                (null_mut(), OBJECT_OWNER_NONE),
                (null_mut(), (aligned_owner | 1) as i32),
            ] {
                let mut zero_buf = [0u8; 0x7c];
                assert_eq!(
                    NtGdiGetStats(hp, 0, pt, zero_buf.as_mut_ptr(), 0x7c),
                    STATUS_SUCCESS
                );
                assert_eq!(read_counts(&zero_buf, 0), [0u32; MAX_TYPE]);
            }

            // Delete all created objects and verify counts return to exact baseline.
            assert_eq!(DeleteObject(server_meta as usize), TRUE);
            assert_eq!(DeleteObject(pen), TRUE);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteColorSpace(cs), TRUE);
            assert_eq!(DeleteObject(pal), TRUE);
            assert_eq!(delete_client_object(client_obj), TRUE);
            assert_eq!(DeleteObject(bmp), TRUE);
            assert_eq!(DeleteObject(rgn), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);

            let mut final_raw = [0u8; 0x7c];
            assert_eq!(
                NtGdiGetStats(pid_with_low_bits, 0, current, final_raw.as_mut_ptr(), 0x7c),
                STATUS_SUCCESS
            );
            assert_eq!(read_counts(&final_raw, 0), baseline);
        }
    }
}
