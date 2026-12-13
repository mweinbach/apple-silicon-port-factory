//! Numbered Win64 object calls. See Wine 12.0-rc2 dlls/rpcrt4/thunks.c
//! (Copyright 2009, 2023 Alexandre Julliard) and dlls/rpcrt4/{cproxy.c,
//! cpsf.h}. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! RPCRT4 owns the interpreter, method metadata and object lifetimes. Its
//! Oi2 parser accepts integer/pointer calls fitting the eight-register and
//! stack-word window below. Floating point and longer signatures cannot
//! reach this path. A delegated call also needs a guest wrapper whose
//! base object is an interpreted proxy published by the same factory layer.

use crate::misc::oleaut32::marshal::{check, BAD_STUB};
use crate::misc::rpcrt4::{
    builtin_thunk, registered_proxy_connected, registered_stubless_call, NdrProxyErrorHandler,
};

unsafe fn base_object(outer: usize, index: usize, name: &str, native: usize) -> Option<usize> {
    // The Win64 StdProxyImpl header has a base_object at +0x20 relative
    // to its public interface. Never reinterpret the channel or private
    // fields of an existing non-delegating RPCRT4 object as a base.
    if registered_proxy_connected(outer).is_some() || check(outer as *const u8, 40, false).is_err()
    {
        return None;
    }
    let object = outer as *const usize;
    let table = object.read_unaligned() as *const usize;
    check(table.cast(), (index + 1) * 8, false).ok()?;
    let target = table.add(index).read_unaligned();
    if target != native && builtin_thunk("combase.dll", name) != Some(target) {
        return None;
    }
    let base = object.add(4).read_unaligned();
    (base != 0 && base != outer).then_some(base)
}

macro_rules! methods {
    ($(($index:literal, $client:ident, $forward:ident)),* $(,)?) => { $(
        pub unsafe extern "win64" fn $client(
            this: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64,
        ) -> isize {
            registered_stubless_call($index, [this, b, c, d, e, f, g, h])
        }

        pub unsafe extern "win64" fn $forward(
            this: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64,
        ) -> isize {
            let Some(base) = base_object(
                this as usize, $index, stringify!($forward), $forward as *const () as usize,
            ) else {
                return NdrProxyErrorHandler(BAD_STUB) as isize;
            };
            $client(base as u64, b, c, d, e, f, g, h)
        }
    )* };
}

methods!(
    (3, ObjectStublessClient3, NdrProxyForwardingFunction3),
    (4, ObjectStublessClient4, NdrProxyForwardingFunction4),
    (5, ObjectStublessClient5, NdrProxyForwardingFunction5),
    (6, ObjectStublessClient6, NdrProxyForwardingFunction6),
    (7, ObjectStublessClient7, NdrProxyForwardingFunction7),
    (8, ObjectStublessClient8, NdrProxyForwardingFunction8),
    (9, ObjectStublessClient9, NdrProxyForwardingFunction9),
    (10, ObjectStublessClient10, NdrProxyForwardingFunction10),
    (11, ObjectStublessClient11, NdrProxyForwardingFunction11),
    (12, ObjectStublessClient12, NdrProxyForwardingFunction12),
    (13, ObjectStublessClient13, NdrProxyForwardingFunction13),
    (14, ObjectStublessClient14, NdrProxyForwardingFunction14),
    (15, ObjectStublessClient15, NdrProxyForwardingFunction15),
    (16, ObjectStublessClient16, NdrProxyForwardingFunction16),
    (17, ObjectStublessClient17, NdrProxyForwardingFunction17),
    (18, ObjectStublessClient18, NdrProxyForwardingFunction18),
    (19, ObjectStublessClient19, NdrProxyForwardingFunction19),
    (20, ObjectStublessClient20, NdrProxyForwardingFunction20),
    (21, ObjectStublessClient21, NdrProxyForwardingFunction21),
    (22, ObjectStublessClient22, NdrProxyForwardingFunction22),
    (23, ObjectStublessClient23, NdrProxyForwardingFunction23),
    (24, ObjectStublessClient24, NdrProxyForwardingFunction24),
    (25, ObjectStublessClient25, NdrProxyForwardingFunction25),
    (26, ObjectStublessClient26, NdrProxyForwardingFunction26),
    (27, ObjectStublessClient27, NdrProxyForwardingFunction27),
    (28, ObjectStublessClient28, NdrProxyForwardingFunction28),
    (29, ObjectStublessClient29, NdrProxyForwardingFunction29),
    (30, ObjectStublessClient30, NdrProxyForwardingFunction30),
    (31, ObjectStublessClient31, NdrProxyForwardingFunction31),
    (32, ObjectStublessClient32, NdrProxyForwardingFunction32),
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_dereference_unregistered_client_or_mismatched_delegation() {
        unsafe {
            let bad = NdrProxyErrorHandler(BAD_STUB) as isize;
            let mut table = [0usize; 33];
            table[32] = NdrProxyForwardingFunction32 as *const () as usize;
            let mut outer = [0u8; 42];
            let object = outer.as_mut_ptr().add(1).cast::<usize>();
            object.write_unaligned(table.as_ptr() as usize);
            object.add(4).write_unaligned(17);
            assert_eq!(
                base_object(
                    object as usize,
                    32,
                    "NdrProxyForwardingFunction32",
                    table[32]
                ),
                Some(17)
            );
            assert_eq!(
                base_object(object as usize, 3, "NdrProxyForwardingFunction3", table[32]),
                None
            );
            for entry in [
                ObjectStublessClient3,
                ObjectStublessClient32,
                NdrProxyForwardingFunction3,
                NdrProxyForwardingFunction32,
            ] {
                assert_eq!(entry(0, 0, 0, 0, 0, 0, 0, 0), bad);
                assert_eq!(entry(object as u64, 55, 0, 0, 0, 0, 0, 0), bad);
            }
            assert_eq!((outer[0], outer[41]), (0, 0));
        }
    }
}
