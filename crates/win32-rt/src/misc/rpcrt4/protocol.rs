//! Local RPC capability checks. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/rpc_transport.c (Copyright 2001 Ove Kåven, TransGaming
//! Technologies, 2003 Mike Hearn, 2004 Filip Navara, 2006 Mike McCormack
//! and Damjan Jovanovic), rpc_binding.c (Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2003 Mike Hearn, 2004 Filip Navara,
//! 2006 CodeWeavers), rpc_server.c (Copyright 2001 Ove Kåven, TransGaming
//! Technologies, 2004 Filip Navara and 2006-2008 Robert Shearman for
//! CodeWeavers). LGPL-2.1-or-later.

use super::{binding, writable_slot, INVALID_ARG, INVALID_BINDING, STRING_TOO_LONG};
use std::ptr;

const PROTSEQ_NOT_SUPPORTED: i32 = 1703;
const INVALID_RPC_PROTSEQ: i32 = 1704;
const NO_BINDINGS: i32 = 1718;
const NO_PROTSEQS: i32 = 1719;
const NO_CALL_ACTIVE: i32 = 1725;

pub(super) unsafe fn check<T: binding::Unit>(name: *const T) -> i32 {
    let units = match binding::bounded(name, 16) {
        Ok(units) => units,
        Err(STRING_TOO_LONG) => return INVALID_RPC_PROTSEQ,
        Err(e) => return e,
    };
    classify(&units)
}

pub(super) fn classify<T: binding::Unit>(units: &[T]) -> i32 {
    // Microsoft RPC's String Binding table, including legacy spellings.
    // A recognized sequence can still be unavailable. The local descriptor
    // and tower codecs do not provide a working RPC transport.
    const KNOWN: &[&[u8]] = &[
        b"ncacn_nb_tcp",
        b"ncacn_nb_ipx",
        b"ncacn_nb_nb",
        b"ncacn_ip_tcp",
        b"ncacn_np",
        b"ncacn_spx",
        b"ncacn_dnet_nsp",
        b"ncacn_at_dsp",
        b"ncacn_vns_spp",
        b"ncadg_mq",
        b"ncacn_http",
        b"ncadg_ip_udp",
        b"ncadg_ipx",
        b"ncalrpc",
    ];
    // Like Wine, match the case-sensitive ASCII identifiers, without a
    // lossy ANSI conversion of an arbitrary guest WCHAR.
    if KNOWN
        .iter()
        .any(|p| units.iter().copied().eq(p.iter().copied().map(T::from)))
    {
        PROTSEQ_NOT_SUPPORTED
    } else {
        INVALID_RPC_PROTSEQ
    }
}

pub(super) unsafe fn enumerate(out: *mut *mut u8) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    // RpcNetworkInqProtseqs specifies NULL and RPC_S_NO_PROTSEQS when the
    // runtime and OS have no usable RPC protocol sequence in common.
    out.write_unaligned(ptr::null_mut());
    NO_PROTSEQS
}

pub(super) unsafe fn server_bindings(out: *mut *mut u8) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    // RpcServerInqBindings reports registered listener bindings only.
    // Client metadata and a local manager EPV do not register a protocol
    // sequence. The documented empty result is RPC_S_NO_BINDINGS and NULL.
    out.write_unaligned(ptr::null_mut());
    NO_BINDINGS
}

pub(super) unsafe fn client_pid(binding: usize, out: *mut u32) -> i32 {
    if binding == 0 && super::I_RpcGetCurrentCallHandle() == 0 {
        return NO_CALL_ACTIVE;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    // An explicit handle is either invalid or a local client-side
    // descriptor. Neither has an incoming connection with a peer PID.
    INVALID_BINDING
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{
        INVALID_RPC_PROTSEQ, NO_BINDINGS, NO_CALL_ACTIVE, NO_PROTSEQS, PROTSEQ_NOT_SUPPORTED,
    };

    #[test]
    fn recognized_spelling_is_distinct_from_transport_support() {
        unsafe {
            for name in [
                "ncalrpc",
                "ncacn_ip_tcp",
                "ncacn_np",
                "ncacn_http",
                "ncadg_ip_udp",
            ] {
                let ansi = std::ffi::CString::new(name).unwrap();
                assert_eq!(
                    RpcNetworkIsProtseqValidA(ansi.as_ptr().cast()),
                    PROTSEQ_NOT_SUPPORTED
                );
                let mut bytes = [0xa5u8; 35];
                let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
                for (index, ch) in name.encode_utf16().chain([0]).enumerate() {
                    wide.add(index).write_unaligned(ch);
                }
                assert_eq!(RpcNetworkIsProtseqValidW(wide), PROTSEQ_NOT_SUPPORTED);
                wide.write_unaligned(0x16e); // The low byte alone would spell "n".
                assert_eq!(RpcNetworkIsProtseqValidW(wide), INVALID_RPC_PROTSEQ);
            }
            for input in [
                b"\0".as_slice(),
                b"ncacn_foo\0",
                b"NcAlRpc\0",
                b"ncacn_ip_tcp:somehost\0",
            ] {
                assert_eq!(
                    RpcNetworkIsProtseqValidA(input.as_ptr()),
                    INVALID_RPC_PROTSEQ
                );
            }
            assert_eq!(RpcNetworkIsProtseqValidW(ptr::null()), INVALID_RPC_PROTSEQ);
            assert_eq!(
                RpcNetworkIsProtseqValidA(usize::MAX as *const u8),
                INVALID_ARG
            );
        }
    }

    #[test]
    fn no_transport_yields_no_vector_and_no_active_server_call() {
        unsafe {
            let mut buffer = [0xceu8; 10];
            let slot = buffer.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(RpcNetworkInqProtseqsA(slot), NO_PROTSEQS);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcProtseqVectorFreeA(slot), OK);
            slot.write_unaligned(1usize as *mut u8);
            assert_eq!(RpcNetworkInqProtseqsW(slot), NO_PROTSEQS);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcProtseqVectorFreeW(slot), OK);
            assert_eq!((buffer[0], buffer[9]), (0xce, 0xce));
            assert_eq!(RpcNetworkInqProtseqsA(ptr::null_mut()), INVALID_ARG);
            assert_eq!(RpcNetworkInqProtseqsW(usize::MAX as *mut _), INVALID_ARG);
            let mut handle = 0;
            let mut pid = 0xaabb_ccdd;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:\0".as_ptr(), &mut handle),
                OK
            );
            slot.write_unaligned(1usize as *mut u8);
            assert_eq!(RpcServerInqBindings(slot), NO_BINDINGS);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcBindingVectorFree(slot), INVALID_ARG);
            assert_eq!((buffer[0], buffer[9]), (0xce, 0xce));
            assert_eq!(RpcServerInqBindings(ptr::null_mut()), INVALID_ARG);
            assert_eq!(I_RpcGetCurrentCallHandle(), 0);
            assert_eq!(I_RpcBindingInqLocalClientPID(0, &mut pid), NO_CALL_ACTIVE);
            assert_eq!(
                I_RpcBindingInqLocalClientPID(handle, &mut pid),
                INVALID_BINDING
            );
            assert_eq!(
                I_RpcBindingInqLocalClientPID(usize::MAX, &mut pid),
                INVALID_BINDING
            );
            assert_eq!(
                I_RpcBindingInqLocalClientPID(handle, ptr::null_mut()),
                INVALID_ARG
            );
            assert_eq!(pid, 0xaabb_ccdd);
            assert_eq!(RpcBindingFree(&mut handle), OK);
        }
    }

    #[test]
    fn capability_bindings_have_the_expected_abis() {
        // Separate codegen units can emit distinct copies of this small
        // routine. Exercise the actual registered entry through its ABI.
        let current: unsafe extern "win64" fn() -> usize = I_RpcGetCurrentCallHandle;
        let resolved: unsafe extern "win64" fn() -> usize = unsafe {
            std::mem::transmute(crate::lookup("rpcrt4.dll", "I_RpcGetCurrentCallHandle").unwrap())
        };
        unsafe {
            assert_eq!(resolved(), 0);
            assert_eq!(current(), 0);
        }
        let _: unsafe extern "win64" fn(usize, *mut u32) -> i32 = I_RpcBindingInqLocalClientPID;
        let _: unsafe extern "win64" fn(*const u8) -> i32 = RpcNetworkIsProtseqValidA;
        let _: unsafe extern "win64" fn(*const u16) -> i32 = RpcNetworkIsProtseqValidW;
        let _: [unsafe extern "win64" fn(*mut *mut u8) -> i32; 7] = [
            RpcServerInqBindings,
            RpcNetworkInqProtseqsA,
            RpcNetworkInqProtseqsW,
            RpcProtseqVectorFreeA,
            RpcProtseqVectorFreeW,
            RpcIfIdVectorFree,
            RpcMgmtStatsVectorFree,
        ];
        for (name, address) in [
            (
                "I_RpcBindingInqLocalClientPID",
                I_RpcBindingInqLocalClientPID as *const (),
            ),
            (
                "RpcNetworkIsProtseqValidA",
                RpcNetworkIsProtseqValidA as *const (),
            ),
            (
                "RpcNetworkIsProtseqValidW",
                RpcNetworkIsProtseqValidW as *const (),
            ),
            (
                "RpcNetworkInqProtseqsA",
                RpcNetworkInqProtseqsA as *const (),
            ),
            (
                "RpcNetworkInqProtseqsW",
                RpcNetworkInqProtseqsW as *const (),
            ),
            ("RpcServerInqBindings", RpcServerInqBindings as *const ()),
            ("RpcProtseqVectorFreeA", RpcProtseqVectorFreeA as *const ()),
            ("RpcProtseqVectorFreeW", RpcProtseqVectorFreeW as *const ()),
            ("RpcIfIdVectorFree", RpcIfIdVectorFree as *const ()),
            (
                "RpcMgmtStatsVectorFree",
                RpcMgmtStatsVectorFree as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(address), "{name}");
        }
    }
}
