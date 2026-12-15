//! Historical `dbghelp.dll!SymSetSymWithAddr64` backed by the guest module
//! symbol store (`misc::dbghelp::symbols`).
//!
//! # Factual ABI & behavior evidence
//! XP 64-Bit Edition 2002 IA64 dbghelp.dll 5.1.2600.0 (PE32+,
//! SHA256 a5e30dc5db277fc68fec01a21f2ae5d5749dfe5d68f7a9066e1f1fe6ca6e9cfe)
//! exports #82 at code RVA 0x44be0..0x45040. Registers r32..r35
//! corroborate the four parameters below with Win64 pointer widths.
//! Wine declares the name without a fixed ordinal.
//! Static `llvm-objdump -d` + MSF7 PDB inspection of retail Microsoft
//! `dbghelp.dll` `5.1.2600.5512 (xpsp.080413-2105)` (`4802A0B2a1000`, SHA-256
//! `089f9c92b677a138baba4817624e8ca49b7e507b7d6fa0b1a3b4302b354b5c7e`, matching
//! `dbghelp.pdb` `7FA1C63A9BF54470BCA31E35A94F49971`, SHA-256
//! `aaa14296b1c8bea0babe4e5fe889a1e59152751a862ee1db1e84f3be449d9153`), cross-
//! checked against later Win64 `dbghelp.dll` images (`6.1.7100.0`,
//! `6.12.0002.633` SHA-256
//! `13f0c74845318b52b76e6000564b1a99c37de48422b44ac74d034fa222c65a23`,
//! `6.2.9200.16384`, `10.0.19041.1`) where the export was retired while Wine 12
//! `dbghelp.spec` retains it on Win64:
//!
//! - Export `#83` (`RVA 0x1bb4d`, VA `0x59a7bb4d`, PDB `_SymSetSymWithAddr64@20`,
//!   `retl $0x14` = `4 + 8 + 4 + 4` bytes; architecture-neutral Win64 ABI
//!   `BOOL IMAGEAPI SymSetSymWithAddr64(HANDLE hProcess, DWORD64 dwAddr,
//!   LPCSTR SymName, PIMAGEHLP_SYMBOL64 Symbol)`):
//!   1. Rejects `SymName == NULL` first with `ERROR_INVALID_PARAMETER` (`87`)
//!      before checking `hProcess`.
//!   2. Resolves `hProcess` (`FindProcessEntry`, `0x59a7eca1`); fails with
//!      `ERROR_INVALID_HANDLE` (`6`) if uninitialized.
//!   3. Resolves the loaded module containing `dwAddr` (`GetModuleForPC`,
//!      `0x59a7ece5`, exact-base flag `0`) and loads deferred symbols
//!      (`LoadSymbols`, `0x59a82061`); fails with `ERROR_MOD_NOT_FOUND` (`126`)
//!      if no loaded module contains `dwAddr`.
//!   4. Probes existing symbols covering `dwAddr` (`GetSymFromAddr`,
//!      `0x59a80609`); if a symbol already covers `dwAddr`, fails with
//!      `ERROR_ALREADY_EXISTS` (`183`) without mutating the table or `*Symbol`.
//!   5. Allocates a user-generated symbol at `dwAddr` (`AllocSym`, `0x59a7ee12`,
//!      `CompleteSymbolTable`, `0x59a7ef3e`) in the module's symbol table and
//!      populates the caller's `IMAGEHLP_SYMBOL64` (`symcpy64`, `0x59a7f6e9`:
//!      `+0x08 Address`, `+0x10 Size`, `+0x14 Flags`, `+0x1c Name` bounded by
//!      `+0x18 MaxNameLength`), returning `TRUE`.

use crate::types::*;

pub unsafe extern "win64" fn SymSetSymWithAddr64(
    process: HANDLE,
    addr: u64,
    sym_name: LPCSTR,
    symbol: *mut u8,
) -> BOOL {
    super::symbols::set_legacy_symbol(process, addr, sym_name, symbol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb;
    use super::super::symbols::{SymAddSymbol, SymDeleteSymbol};
    const IMAGEHLP_SYMBOL64_SIZE: usize = 32;
    const MAX_NAME: usize = 2000;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::dbghelp::{
        SymCleanup, SymFromAddr, SymFromName, SymGetSymFromAddr64, SymGetSymFromName64,
        SymGetSymNext64, SymInitialize, SymLoadModule64, SymLoadModuleEx,
    };
    use std::ptr::{null, null_mut};

    const BASE_VIRT: u64 = 0x0000_0001_4285_0000;
    const BASE_MANUAL: u64 = 0x0000_0001_4286_0000;
    const MOD_SIZE: u32 = 0x2000;
    const SLMFLAG_VIRTUAL: u32 = 1;
    const FLAG_VIRTUAL: u32 = 0x1000;

    fn make_legacy_sym(max_name: u32, fill: u8) -> [u8; 128] {
        let mut buf = [fill; 128];
        buf[..4].copy_from_slice(&(IMAGEHLP_SYMBOL64_SIZE as u32).to_le_bytes());
        buf[24..28].copy_from_slice(&max_name.to_le_bytes());
        buf
    }

    unsafe fn read_cstr(ptr: *const u8, limit: usize) -> String {
        let slice = std::slice::from_raw_parts(ptr, limit);
        let len = slice.iter().position(|&b| b == 0).unwrap_or(limit);
        String::from_utf8_lossy(&slice[..len]).into_owned()
    }

    #[test]
    fn set_sym_with_addr64_stores_queries_conflicts_and_deletes() {
        let process = 0x2850_0001usize as HANDLE;
        unsafe {
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            assert_eq!(
                SymLoadModuleEx(
                    process,
                    null_mut(),
                    c"virt285.dll".as_ptr().cast(),
                    c"virt285".as_ptr().cast(),
                    BASE_VIRT,
                    MOD_SIZE,
                    null_mut(),
                    SLMFLAG_VIRTUAL,
                ),
                BASE_VIRT
            );
            assert_eq!(
                SymLoadModule64(
                    process,
                    null_mut(),
                    c"manual285.dll".as_ptr().cast(),
                    c"manual285".as_ptr().cast(),
                    BASE_MANUAL,
                    MOD_SIZE,
                ),
                BASE_MANUAL
            );

            // Pre-existing sized symbol [BASE_VIRT + 0x100, BASE_VIRT + 0x140).
            assert_eq!(
                SymAddSymbol(
                    process,
                    BASE_VIRT,
                    c"existing_fn".as_ptr().cast(),
                    BASE_VIRT + 0x100,
                    0x40,
                    0,
                ),
                TRUE
            );

            // Conflict at start and interior of existing symbol -> ERROR_ALREADY_EXISTS, no output clobber.
            let mut conflict = make_legacy_sym(64, 0xA5);
            let snapshot = conflict;
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x100,
                    c"dup_start".as_ptr().cast(),
                    conflict.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(conflict, snapshot);

            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x120,
                    c"dup_mid".as_ptr().cast(),
                    conflict.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(conflict, snapshot);

            // First uncovered address right after existing_fn succeeds and preserves LastError.
            let target = BASE_VIRT + 0x140;
            teb::set_last_error(0x1234);
            let mut out = make_legacy_sym(64, 0xCC);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    target,
                    c"added_285".as_ptr().cast(),
                    out.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1234);
            assert_eq!(out.as_ptr().add(8).cast::<u64>().read_unaligned(), target);
            assert_eq!(out.as_ptr().add(16).cast::<u32>().read_unaligned(), 0);
            assert_eq!(
                out.as_ptr().add(20).cast::<u32>().read_unaligned(),
                FLAG_VIRTUAL
            );
            assert_eq!(read_cstr(out.as_ptr().add(28), 64), "added_285");

            // Duplicate at the same address fails with ERROR_ALREADY_EXISTS.
            let mut dup = make_legacy_sym(64, 0x5A);
            let dup_snap = dup;
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    target,
                    c"second_285".as_ptr().cast(),
                    dup.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(dup, dup_snap);

            // Observable via SymGetSymFromAddr64, SymFromAddr, SymGetSymFromName64, SymFromName, SymGetSymNext64.
            let mut disp: u64 = 0xDEAD;
            let mut q_legacy = make_legacy_sym(64, 0);
            assert_eq!(
                SymGetSymFromAddr64(process, target, &mut disp, q_legacy.as_mut_ptr()),
                TRUE
            );
            assert_eq!(disp, 0);
            assert_eq!(
                q_legacy.as_ptr().add(8).cast::<u64>().read_unaligned(),
                target
            );
            assert_eq!(read_cstr(q_legacy.as_ptr().add(28), 64), "added_285");

            let mut si = [0u8; 160];
            si[..4].copy_from_slice(&88u32.to_le_bytes());
            si[80..84].copy_from_slice(&64u32.to_le_bytes());
            disp = 0xBEEF;
            assert_eq!(SymFromAddr(process, target, &mut disp, si.as_mut_ptr()), TRUE);
            assert_eq!(disp, 0);
            assert_eq!(si.as_ptr().add(32).cast::<u64>().read_unaligned(), BASE_VIRT);
            assert_eq!(si.as_ptr().add(56).cast::<u64>().read_unaligned(), target);
            assert_eq!(read_cstr(si.as_ptr().add(84), 64), "added_285");

            let mut by_name = make_legacy_sym(64, 0);
            assert_eq!(
                SymGetSymFromName64(
                    process,
                    c"virt285!added_285".as_ptr().cast(),
                    by_name.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                by_name.as_ptr().add(8).cast::<u64>().read_unaligned(),
                target
            );

            let mut si_name = [0u8; 160];
            si_name[..4].copy_from_slice(&88u32.to_le_bytes());
            si_name[80..84].copy_from_slice(&64u32.to_le_bytes());
            assert_eq!(
                SymFromName(
                    process,
                    c"added_285".as_ptr().cast(),
                    si_name.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                si_name.as_ptr().add(56).cast::<u64>().read_unaligned(),
                target
            );

            // Next symbol after existing_fn is added_285.
            let mut next = make_legacy_sym(64, 0);
            next[8..16].copy_from_slice(&(BASE_VIRT + 0x100).to_le_bytes());
            assert_eq!(SymGetSymNext64(process, next.as_mut_ptr()), TRUE);
            assert_eq!(next.as_ptr().add(8).cast::<u64>().read_unaligned(), target);
            assert_eq!(read_cstr(next.as_ptr().add(28), 64), "added_285");

            // Delete and re-set at the same address with a new name.
            assert_eq!(
                SymDeleteSymbol(
                    process,
                    BASE_VIRT,
                    c"added_285".as_ptr().cast(),
                    target,
                    0,
                ),
                TRUE
            );
            let mut replaced = make_legacy_sym(64, 0);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    target,
                    c"replaced_285".as_ptr().cast(),
                    replaced.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(read_cstr(replaced.as_ptr().add(28), 64), "replaced_285");

            // Also works on a SymLoadModule64-registered module with no prior Store.
            let manual_addr = BASE_MANUAL + 0x200;
            let mut manual_out = make_legacy_sym(64, 0);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    manual_addr,
                    c"manual_sym".as_ptr().cast(),
                    manual_out.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                manual_out.as_ptr().add(8).cast::<u64>().read_unaligned(),
                manual_addr
            );
            assert_eq!(read_cstr(manual_out.as_ptr().add(28), 64), "manual_sym");

            assert_eq!(SymCleanup(process), TRUE);
        }
    }

    #[test]
    fn set_sym_with_addr64_validates_errors_truncation_and_vm_guards() {
        let process = 0x2850_0002usize as HANDLE;
        unsafe {
            // Retail order: NULL SymName fails with ERROR_INVALID_PARAMETER even before SymInitialize.
            let mut out = make_legacy_sym(32, 0);
            assert_eq!(
                SymSetSymWithAddr64(process, BASE_VIRT + 0x10, null(), out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Uninitialized process with non-NULL SymName -> ERROR_INVALID_HANDLE.
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x10,
                    c"uninit".as_ptr().cast(),
                    out.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            assert_eq!(
                SymLoadModuleEx(
                    process,
                    null_mut(),
                    c"guard285.dll".as_ptr().cast(),
                    c"guard285".as_ptr().cast(),
                    BASE_VIRT,
                    MOD_SIZE,
                    null_mut(),
                    SLMFLAG_VIRTUAL,
                ),
                BASE_VIRT
            );

            // Address outside any loaded module -> ERROR_MOD_NOT_FOUND.
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + u64::from(MOD_SIZE),
                    c"oob".as_ptr().cast(),
                    out.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_MOD_NOT_FOUND);

            // Empty name and > MAX_NAME fail without inserting.
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x20,
                    c"".as_ptr().cast(),
                    out.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut too_long = vec![b'a'; MAX_NAME + 1];
            too_long.push(0);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x20,
                    too_long.as_ptr(),
                    out.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // NULL or undersized Symbol fails without inserting into the store.
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x20,
                    c"after_bad_out".as_ptr().cast(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let mut small = make_legacy_sym(32, 0);
            small[..4].copy_from_slice(&16u32.to_le_bytes());
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x20,
                    c"after_bad_out".as_ptr().cast(),
                    small.as_mut_ptr(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Guard-page and read-only VM checks + unaligned pointer handling (16 KiB host-page aligned).
            let pages = VirtualAlloc(null_mut(), 0x8000, 0x3000, 0x04) as *mut u8;
            assert!(!pages.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, 0x01, &mut old),
                TRUE
            );

            // Unterminated name hitting guard page fails without inserting.
            let bad_name = pages.add(0x3FFC);
            std::ptr::write_bytes(bad_name, b'x', 4);
            assert_eq!(
                SymSetSymWithAddr64(process, BASE_VIRT + 0x20, bad_name, out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Output buffer straddling into guard page fails without inserting.
            let straddle = pages.add(0x3FF0);
            straddle
                .cast::<u32>()
                .write_unaligned(IMAGEHLP_SYMBOL64_SIZE as u32);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x20,
                    c"after_bad_out".as_ptr().cast(),
                    straddle,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid name ending right before guard page + unaligned output at pages + 1 succeeds.
            let edge_name = pages.add(0x3FFB);
            std::ptr::copy_nonoverlapping(b"edge\0".as_ptr(), edge_name, 5);
            let unaligned = pages.add(1);
            std::ptr::write_bytes(unaligned, 0xEE, 48);
            unaligned
                .cast::<u32>()
                .write_unaligned(IMAGEHLP_SYMBOL64_SIZE as u32);
            unaligned.add(24).cast::<u32>().write_unaligned(16);
            assert_eq!(
                SymSetSymWithAddr64(process, BASE_VIRT + 0x20, edge_name, unaligned),
                TRUE
            );
            assert_eq!(
                unaligned.add(8).cast::<u64>().read_unaligned(),
                BASE_VIRT + 0x20
            );
            assert_eq!(read_cstr(unaligned.add(28), 16), "edge");

            // Read-only output buffer fails without inserting.
            assert_eq!(VirtualProtect(pages.cast(), 0x4000, 0x02, &mut old), TRUE);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x30,
                    c"ro_fail".as_ptr().cast(),
                    unaligned,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Truncation with MaxNameLength == 5 and MaxNameLength == 0 (leaves Name untouched).
            let mut trunc = make_legacy_sym(5, 0x77);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x30,
                    c"abcdefgh".as_ptr().cast(),
                    trunc.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(&trunc[28..33], b"abcd\0");
            assert_eq!(trunc[33], 0x77);

            let mut zero_cap = make_legacy_sym(0, 0x66);
            assert_eq!(
                SymSetSymWithAddr64(
                    process,
                    BASE_VIRT + 0x40,
                    c"zero_cap".as_ptr().cast(),
                    zero_cap.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                zero_cap.as_ptr().add(8).cast::<u64>().read_unaligned(),
                BASE_VIRT + 0x40
            );
            assert_eq!(zero_cap[28], 0x66);

            assert_eq!(VirtualFree(pages.cast(), 0, 0x8000), TRUE);
            assert_eq!(SymCleanup(process), TRUE);
        }
    }
}
