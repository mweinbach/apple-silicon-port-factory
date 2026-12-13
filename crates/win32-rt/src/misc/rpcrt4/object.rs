//! Object UUID to manager type UUID associations. RpcObjectSetType adapted
//! from Wine 12.0-rc2 dlls/rpcrt4/rpc_server.c, Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2004 Filip Navara and 2006-2008 Robert Shearman
//! for CodeWeavers. LGPL-2.1-or-later. The optional lookup and callback follow
//! Microsoft's rpcdce.h contracts for RpcObjectInqType and RpcObjectSetInqFn.

use super::{guest_callback, uuid, writable_slot, Uuid, INVALID_ARG, OK, OUT_OF_MEMORY};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ptr;
use std::sync::{LazyLock, Mutex};

const NIL: Uuid = [0; 16];
const INVALID_OBJECT: i32 = 1900;
const ALREADY_REGISTERED: i32 = 1711;
const OBJECT_NOT_FOUND: i32 = 1710;

#[derive(Default)]
struct Registry {
    types: HashMap<Uuid, Uuid>,
    inquiry: usize,
}

static OBJECTS: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

pub(super) unsafe fn set(object: *const u8, ty: *const u8) -> i32 {
    let Some([object, ty]) = uuid::inputs([object, ty], ptr::null_mut()) else {
        return INVALID_ARG;
    };
    if object == NIL {
        return INVALID_OBJECT;
    }
    let mut registry = defer_lock(&OBJECTS);
    if ty == NIL {
        registry.types.remove(&object);
    } else {
        if registry.types.contains_key(&object) {
            return ALREADY_REGISTERED;
        }
        if registry.types.try_reserve(1).is_err() {
            return OUT_OF_MEMORY;
        }
        registry.types.insert(object, ty);
    }
    OK
}

pub(super) fn register(inquiry: usize) -> i32 {
    if inquiry != 0 && !guest_callback(inquiry) {
        return INVALID_ARG;
    }
    defer_lock(&OBJECTS).inquiry = inquiry;
    OK
}

pub(super) unsafe fn query(object: *const u8, out: *mut u8) -> i32 {
    let out = out.cast::<Uuid>();
    if !out.is_null() && !writable_slot(out) {
        return INVALID_ARG;
    }
    let Some([object]) = uuid::inputs([object], ptr::null_mut()) else {
        return INVALID_ARG;
    };
    let (known, inquiry) = {
        let registry = defer_lock(&OBJECTS);
        (registry.types.get(&object).copied(), registry.inquiry)
    };
    let (value, status) = if object == NIL {
        (NIL, OK)
    } else if let Some(value) = known {
        (value, OK)
    } else if inquiry == 0 {
        (NIL, OBJECT_NOT_FOUND)
    } else {
        // The callback may change the mapping, remove itself or alter
        // the output mapping. Use aligned, independent UUIDs even for
        // a status-only inquiry or an unaligned, in-place query.
        if !guest_callback(inquiry) {
            return INVALID_ARG;
        }
        #[repr(align(4))]
        struct Guid(Uuid);
        let mut input = Guid(object);
        let mut value = Guid(NIL);
        let mut status = OBJECT_NOT_FOUND;
        crate::call_guest8(
            inquiry,
            input.0.as_mut_ptr() as u64,
            value.0.as_mut_ptr() as u64,
            ptr::addr_of_mut!(status) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if !out.is_null() && !writable_slot(out) {
            return INVALID_ARG;
        }
        (value.0, status)
    };
    if !out.is_null() {
        out.write_unaligned(value);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::super::{RpcObjectInqType, RpcObjectSetInqFn, RpcObjectSetType};
    use super::*;

    #[test]
    fn object_types_copy_inputs_and_allow_status_only_and_aliased_queries() {
        unsafe {
            let mut bytes = [0x52u8; 34];
            let object = bytes.as_mut_ptr().add(1);
            let ty = object.add(16);
            object.cast::<Uuid>().write_unaligned([0x35; 16]);
            ty.cast::<Uuid>().write_unaligned([0x6b; 16]);
            assert_eq!(RpcObjectSetType(ptr::null(), ty), INVALID_OBJECT);
            assert_eq!(RpcObjectSetType(NIL.as_ptr(), ty), INVALID_OBJECT);
            assert_eq!(RpcObjectSetType(object, ty), OK);
            ty.write(0xc8);
            assert_eq!(RpcObjectSetType(object, ty), ALREADY_REGISTERED);
            assert_eq!(RpcObjectInqType(object, ptr::null_mut()), OK);
            assert_eq!(RpcObjectInqType(object, ty), OK);
            assert_eq!(ty.cast::<Uuid>().read_unaligned(), [0x6b; 16]);
            assert_eq!(RpcObjectInqType(object, object), OK);
            assert_eq!(object.cast::<Uuid>().read_unaligned(), [0x6b; 16]);
            object.cast::<Uuid>().write_unaligned([0x35; 16]);
            assert_eq!(RpcObjectSetType(object, ptr::null()), OK);
            assert_eq!(RpcObjectInqType(object, ty), OBJECT_NOT_FOUND);
            assert_eq!(ty.cast::<Uuid>().read_unaligned(), NIL);
            assert_eq!(RpcObjectInqType(object, ptr::null_mut()), OBJECT_NOT_FOUND);
            assert_eq!(RpcObjectInqType(NIL.as_ptr(), ty), OK);
            assert_eq!(RpcObjectSetType(object, NIL.as_ptr()), OK);
            assert_eq!(RpcObjectInqType(usize::MAX as *const u8, ty), INVALID_ARG);
            assert_eq!(RpcObjectInqType(object, usize::MAX as *mut _), INVALID_ARG);
            assert_eq!((bytes[0], bytes[33]), (0x52, 0x52));
        }
    }

    #[test]
    fn object_inquiry_callback_is_reentrant_and_explicit_types_take_precedence() {
        use crate::kernel32::memory::{
            virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
        };

        unsafe fn inquiry(
            _entry: u64,
            input: u64,
            output: u64,
            status: u64,
            _a: u64,
            _b: u64,
            _c: u64,
            _d: u64,
            _e: u64,
        ) -> u64 {
            assert_eq!((input as *const Uuid).read_unaligned(), [0x79; 16]);
            assert_eq!(RpcObjectSetInqFn(0), OK);
            assert_eq!(
                RpcObjectSetType(input as *const u8, [0x3cu8; 16].as_ptr()),
                OK
            );
            (output as *mut Uuid).write_unaligned([0x27; 16]);
            (status as *mut i32).write_unaligned(OK);
            u64::MAX // The function is void. Only the status slot matters.
        }

        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(Some(inquiry));
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            let id = [0x79u8; 16];
            let mut answer = NIL;
            assert_eq!(RpcObjectSetInqFn(code), OK);
            assert_eq!(RpcObjectSetInqFn(answer.as_ptr() as usize), INVALID_ARG);
            assert_eq!(RpcObjectInqType(id.as_ptr(), answer.as_mut_ptr()), OK);
            assert_eq!(answer, [0x27; 16]);
            assert_eq!(RpcObjectSetInqFn(code), OK);
            assert_eq!(RpcObjectInqType(id.as_ptr(), answer.as_mut_ptr()), OK);
            assert_eq!(answer, [0x3c; 16]);
            assert_eq!(RpcObjectSetType(id.as_ptr(), NIL.as_ptr()), OK);
            virtual_free(code, 0, MEM_RELEASE).unwrap();
            assert_eq!(
                RpcObjectInqType(id.as_ptr(), answer.as_mut_ptr()),
                INVALID_ARG
            );
            assert_eq!(RpcObjectSetInqFn(0), OK);
            assert_eq!(
                RpcObjectInqType(id.as_ptr(), answer.as_mut_ptr()),
                OBJECT_NOT_FOUND
            );
        }
    }

    #[test]
    fn object_exports_resolve_to_typed_handlers() {
        let set: unsafe extern "win64" fn(*const u8, *const u8) -> i32 = RpcObjectSetType;
        let query: unsafe extern "win64" fn(*const u8, *mut u8) -> i32 = RpcObjectInqType;
        let register: unsafe extern "win64" fn(usize) -> i32 = RpcObjectSetInqFn;
        for (name, address) in [
            ("RpcObjectSetType", set as *const ()),
            ("RpcObjectInqType", query as *const ()),
            ("RpcObjectSetInqFn", register as *const ()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(address), "{name}");
        }
    }
}
