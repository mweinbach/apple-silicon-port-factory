//! Verified guest-local Win64 `rpcrt4.dll` system query export
//! (`rpcrt4::info170`):
//! - `I_RpcSystemFunction001` (op `20` = `g_fSendEEInfo` query)
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against retail Windows 10 and Windows 11 x64 `rpcrt4.dll` binaries
//! with exact matching CodeView `S_PUB32` PDBs (no execution):
//! - Retail Windows 10 `10.0.19041.508` x64 `rpcrt4.dll` (SHA-256
//!   `c81b48fd6c9a69c5b1e9f3aff0deed60455ec6a2b026385e1ef1c244f78b48ab`,
//!   `rpcrt4.pdb` GUID/age `A7C4DF1018334B21D2FE221D3FBF28EE1`):
//!   - `I_RpcSystemFunction001`: ord `#1127`, RVA `0x70d00` (PGO cold block
//!     `0x9e1f4..0x9e3cf`).
//!   - `I_RpcTurnOnEEInfoPropagation`: ord `#1139`, RVA `0xa5370`:
//!     `mov dword ptr [?g_fSendEEInfo@@3HA (RVA 0x10e3c0)], 1; xor eax, eax; ret`.
//!   - `?g_fSendEEInfo@@3HA`: RVA `0x10e3c0`, 4-byte BSS `int` (initial `0`).
//!   - Signature confirmed by companion PDB symbol
//!     `?HTTP2TestHook@@YAJW4tagSystemFunction001Commands@@PEAX1@Z`:
//!     `RPC_STATUS (u32 op, void *in_data, void *out_data)` (`ecx`, `rdx`, `r8`
//!     -> `eax`).
//! - Retail Windows 11 `10.0.26100.268` x64 `rpcrt4.dll` (SHA-256
//!   `159a1b38ef60eaf292240b91d2ffe9787dd8e62d78c4e5de46021613680db004`,
//!   `rpcrt4.pdb` GUID/age `441BD359451B82AFBF0374F5081345E31`):
//!   - `I_RpcSystemFunction001`: ord `#1127`, RVA `0xb8440..0xb86c6`.
//!   - `I_RpcTurnOnEEInfoPropagation`: ord `#1139`, RVA `0xb1870`:
//!     `mov dword ptr [?g_fSendEEInfo@@3HA (RVA 0x103060)], 1; xor eax, eax; ret`.
//!   - `?g_fSendEEInfo@@3HA`: RVA `0x103060`, 4-byte BSS `int` (initial `0`).
//!
//! # Contract & state equivalence
//! - On entry (before dispatching `op`), both Win10 (`0x70d3c`) and Win11
//!   (`0xb848f`) call `RpcpPurgeEEInfoFromThreadIfNecessary(ThreadSelf())`,
//!   clearing the calling thread's extended-error chain (`extended::clear()`).
//! - Op `20` (`0x14`) loads the 4-byte `DWORD` `g_fSendEEInfo` (`0` initially;
//!   `1` after `I_RpcTurnOnEEInfoPropagation`), writes `*(u32 *)out_data`,
//!   ignores `in_data`, preserves `LastError`, and returns `RPC_S_OK` (`0`).
//! - `extended::PROPAGATE` is the exact guest-local equivalent of
//!   `g_fSendEEInfo`: both start at `0`/`false`, are turned on to `1`/`true`
//!   exclusively at runtime by `I_RpcTurnOnEEInfoPropagation`, and control
//!   whether server-side extended error info records propagate across RPC
//!   dispatch boundaries (`extended::Dispatch::enter`).
//! - Unwritable, null, or undersized (<4-byte) `out_data` on op `20` returns
//!   `RPC_S_INVALID_ARG` (`87`) via checked `writable_slot` without faulting.
//! - All other opcodes (HTTP2 test hook `0..=1`, epmapper/remote-client
//!   restriction `2..=5`, RPC verifier `6, 11..=12`, internal `SCALL`/interface
//!   object derefs `7..=10`, retired no-ops `15, 17`, unbacked policy flags
//!   `16, 18, 19, 21`, and unknown codes) have no verified guest-local producer
//!   or consumer and return `RPC_S_CANNOT_SUPPORT` (`1764` / `0x6e4`) without
//!   touching `out_data`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{extended, writable_slot, CANNOT_SUPPORT, INVALID_ARG, OK};
use std::ffi::c_void;

/// `I_RpcSystemFunction001` opcode reading `int g_fSendEEInfo` (`0x14` / `20`).
const OP_GET_SEND_EE_INFO: u32 = 20;

/// Undocumented `rpcrt4.dll` system query / test hook entry point.
///
/// Implements the verified op `20` (`g_fSendEEInfo`) reader backed by
/// `extended::propagation_enabled()` (set by `I_RpcTurnOnEEInfoPropagation`),
/// purging the calling thread's extended-error chain on entry as retail
/// Windows does via `RpcpPurgeEEInfoFromThreadIfNecessary`. Unsupported ops
/// return `RPC_S_CANNOT_SUPPORT` (`1764`).
pub unsafe extern "win64" fn I_RpcSystemFunction001(
    op: u32,
    _in_data: *mut c_void,
    out_data: *mut c_void,
) -> i32 {
    extended::clear();
    match op {
        OP_GET_SEND_EE_INFO => {
            let out = out_data.cast::<u32>();
            if !writable_slot(out) {
                return INVALID_ARG;
            }
            out.write_unaligned(u32::from(extended::propagation_enabled()));
            OK
        }
        _ => CANNOT_SUPPORT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::{GetLastError, SetLastError};
    use crate::misc::rpcrt4::{
        I_RpcGetExtendedError, I_RpcTurnOnEEInfoPropagation, RpcErrorAddRecord,
        RpcErrorClearInformation, RpcErrorEndEnumeration, RpcErrorGetNumberOfRecords,
        RpcErrorStartEnumeration,
    };
    use std::ptr::null_mut;

    const ENTRY_NOT_FOUND: i32 = 1761;
    const INFO_SIZE: usize = 56 + 4 * 24;
    const STATUS_OFFSET: usize = 40;

    struct RestorePropagation(bool);

    impl RestorePropagation {
        fn reset_to(initial: bool) -> Self {
            Self(extended::swap_propagation_for_test(initial))
        }
    }

    impl Drop for RestorePropagation {
        fn drop(&mut self) {
            extended::swap_propagation_for_test(self.0);
        }
    }

    fn make_record(status: u32) -> [u8; INFO_SIZE] {
        let mut buf = [0u8; INFO_SIZE];
        buf[0..4].copy_from_slice(&1u32.to_le_bytes());
        buf[STATUS_OFFSET..STATUS_OFFSET + 4].copy_from_slice(&status.to_le_bytes());
        buf
    }

    #[test]
    fn op20_reads_g_fsendeeinfo_before_and_after_turn_on_unaligned() {
        let _restore = RestorePropagation::reset_to(false);
        unsafe {
            SetLastError(0x1357_2468);

            // Odd-aligned (+1) output slot with surrounding sentinel bytes.
            let mut raw = [0xa5u8, 0xcc, 0xcc, 0xcc, 0xcc, 0x5a];
            let slot = raw.as_mut_ptr().add(1).cast::<c_void>();

            // Initial state is 0; in_data is ignored even if non-null/invalid.
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, usize::MAX as *mut c_void, slot),
                OK
            );
            assert_eq!(u32::from_le_bytes(raw[1..5].try_into().unwrap()), 0);
            assert_eq!((raw[0], raw[5]), (0xa5, 0x5a));
            assert_eq!(GetLastError(), 0x1357_2468);

            // Confirm Dispatch::enter does not propagate while g_fSendEEInfo == 0.
            RpcErrorClearInformation();
            {
                let _call = extended::Dispatch::enter();
                assert_eq!(RpcErrorAddRecord(make_record(0x8007_000e).as_ptr()), OK);
            }
            assert_eq!(I_RpcGetExtendedError(), OK);

            // Real guest producer: I_RpcTurnOnEEInfoPropagation flips state to 1.
            assert_eq!(I_RpcTurnOnEEInfoPropagation(), OK);

            raw[1..5].fill(0xee);
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), slot),
                OK
            );
            assert_eq!(u32::from_le_bytes(raw[1..5].try_into().unwrap()), 1);
            assert_eq!((raw[0], raw[5]), (0xa5, 0x5a));
            assert_eq!(GetLastError(), 0x1357_2468);

            // Confirm Dispatch::enter consumes the same live propagation flag.
            RpcErrorClearInformation();
            {
                let _call = extended::Dispatch::enter();
                assert_eq!(RpcErrorAddRecord(make_record(0x8007_0005).as_ptr()), OK);
            }
            assert_eq!(I_RpcGetExtendedError() as u32, 0x8007_0005);
            RpcErrorClearInformation();
        }
    }

    #[test]
    fn entry_purges_thread_eeinfo_but_preserves_detached_snapshots() {
        let _restore = RestorePropagation::reset_to(false);
        unsafe {
            RpcErrorClearInformation();
            assert_eq!(RpcErrorAddRecord(make_record(0x0000_0456).as_ptr()), OK);
            assert_eq!(I_RpcGetExtendedError(), 0x0000_0456);

            let mut snap = [0u8; 24];
            assert_eq!(RpcErrorStartEnumeration(snap.as_mut_ptr()), OK);

            // Add another record on the thread chain after taking the snapshot.
            assert_eq!(RpcErrorAddRecord(make_record(0x0000_0789).as_ptr()), OK);
            assert_eq!(I_RpcGetExtendedError(), 0x0000_0789);

            // Retail I_RpcSystemFunction001 runs RpcpPurgeEEInfoFromThreadIfNecessary
            // on entry before dispatching op.
            let mut val = 0xdead_beefu32;
            assert_eq!(
                I_RpcSystemFunction001(
                    OP_GET_SEND_EE_INFO,
                    null_mut(),
                    (&mut val as *mut u32).cast::<c_void>(),
                ),
                OK
            );
            assert_eq!(val, 0);
            assert_eq!(I_RpcGetExtendedError(), OK);

            let mut probe = [0u8; 24];
            assert_eq!(RpcErrorStartEnumeration(probe.as_mut_ptr()), ENTRY_NOT_FOUND);

            // Previously started snapshot remains valid and untouched.
            let mut count = -1i32;
            assert_eq!(RpcErrorGetNumberOfRecords(snap.as_mut_ptr(), &mut count), OK);
            assert_eq!(count, 1);
            assert_eq!(RpcErrorEndEnumeration(snap.as_mut_ptr()), OK);

            // Unsupported ops also purge thread EEInfo on entry.
            assert_eq!(RpcErrorAddRecord(make_record(0x0000_0321).as_ptr()), OK);
            assert_eq!(I_RpcSystemFunction001(99, null_mut(), null_mut()), CANNOT_SUPPORT);
            assert_eq!(I_RpcGetExtendedError(), OK);
        }
    }

    #[test]
    fn op20_rejects_invalid_unwritable_and_undersized_outputs() {
        let _restore = RestorePropagation::reset_to(true);
        unsafe {
            SetLastError(0x2468_1357);

            // Null and wrapping pointers.
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), null_mut()),
                INVALID_ARG
            );
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), usize::MAX as *mut c_void),
                INVALID_ARG
            );

            // Undersized 3-byte guest heap block.
            let tiny = crate::heap::alloc(3, false).cast::<u8>();
            assert!(!tiny.is_null());
            std::ptr::write_bytes(tiny, 0x77, 3);
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), tiny.cast::<c_void>()),
                INVALID_ARG
            );
            assert_eq!(std::slice::from_raw_parts(tiny, 3), &[0x77, 0x77, 0x77]);
            assert!(crate::heap::free(tiny.cast::<c_void>()));

            // Read-only, no-access, and RW->RO straddling pages (64 KiB stride).
            let span = 0x20000usize;
            let half = 0x10000usize;
            let base = VirtualAlloc(null_mut(), span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!base.is_null());
            let base_u8 = base.cast::<u8>();
            base_u8.add(half - 4).cast::<u32>().write_unaligned(0x1122_3344);
            base_u8.add(half).cast::<u32>().write_unaligned(0xdead_beef);

            let mut old = 0u32;
            assert_ne!(VirtualProtect(base_u8.add(half).cast(), half, PAGE_READONLY, &mut old), 0);

            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), base_u8.add(half).cast()),
                INVALID_ARG
            );
            assert_eq!(base_u8.add(half).cast::<u32>().read_unaligned(), 0xdead_beef);

            // Straddling 2 RW bytes + 2 RO bytes.
            assert_eq!(
                I_RpcSystemFunction001(
                    OP_GET_SEND_EE_INFO,
                    null_mut(),
                    base_u8.add(half - 2).cast(),
                ),
                INVALID_ARG
            );
            assert_eq!(base_u8.add(half - 4).cast::<u32>().read_unaligned(), 0x1122_3344);

            assert_ne!(VirtualProtect(base_u8.add(half).cast(), half, PAGE_NOACCESS, &mut old), 0);
            assert_eq!(
                I_RpcSystemFunction001(OP_GET_SEND_EE_INFO, null_mut(), base_u8.add(half).cast()),
                INVALID_ARG
            );

            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
            assert_eq!(GetLastError(), 0x2468_1357);
        }
    }

    #[test]
    fn unsupported_ops_return_cannot_support_without_touching_output() {
        let _restore = RestorePropagation::reset_to(true);
        unsafe {
            SetLastError(0x0bad_f00d);
            for op in (0u32..=22).chain([0x7fff_ffff, u32::MAX]) {
                if op == OP_GET_SEND_EE_INFO {
                    continue;
                }
                let mut out = 0xfeed_faceu32;
                assert_eq!(
                    I_RpcSystemFunction001(op, null_mut(), (&mut out as *mut u32).cast::<c_void>()),
                    CANNOT_SUPPORT,
                    "op {op} must return RPC_S_CANNOT_SUPPORT"
                );
                assert_eq!(out, 0xfeed_face);
                assert_eq!(I_RpcSystemFunction001(op, null_mut(), null_mut()), CANNOT_SUPPORT);
            }
            assert_eq!(GetLastError(), 0x0bad_f00d);
        }
    }
}
