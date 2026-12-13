use super::super::{
    NdrAllocate, NdrClientInitializeNew, NdrPointerFree, NdrRpcSmSetClientToOsf, RpcSmAllocate,
    RpcSmClientFree, RpcSmDisableAllocate, RpcSmEnableAllocate, RpcSmFree, RpcSmGetThreadHandle,
    RpcSmSetClientAllocFree, RpcSmSetThreadHandle, RpcSmSwapClientAllocFree, RpcSsDisableAllocate,
    RpcSsEnableAllocate, RpcSsGetThreadHandle, RpcSsSetClientAllocFree, RpcSsSetThreadHandle,
    RpcSsSwapClientAllocFree,
};
use super::*;

#[test]
fn rpc_memory_exports_match_their_handlers() {
    macro_rules! exports {
        ($($name:ident),+ $(,)?) => {
            $(assert_eq!(crate::lookup("rpcrt4.dll", stringify!($name)),
                Some($name as *const ()), stringify!($name));)+
        };
    }
    exports!(
        RpcSmAllocate,
        RpcSmFree,
        RpcSmClientFree,
        RpcSmEnableAllocate,
        RpcSmDisableAllocate,
        RpcSmGetThreadHandle,
        RpcSmSetThreadHandle,
        RpcSmSetClientAllocFree,
        RpcSmSwapClientAllocFree,
        RpcSsAllocate,
        RpcSsFree,
        RpcSsEnableAllocate,
        RpcSsDisableAllocate,
        RpcSsGetThreadHandle,
        RpcSsSetThreadHandle,
        RpcSsSetClientAllocFree,
        RpcSsSwapClientAllocFree,
        NdrRpcSmClientAllocate,
        NdrRpcSmClientFree,
        NdrRpcSmSetClientToOsf,
    );
}

#[test]
fn managed_blocks_are_deferred_and_bound_to_their_environment() {
    unsafe {
        clear_thread_state();
        let mut raw = [0xabu8; 6];
        let status = raw.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(RpcSmGetThreadHandle(status), 0);
        assert_eq!(status.read_unaligned(), OK);
        assert!(RpcSmAllocate(24, status).is_null());
        assert_eq!(status.read_unaligned(), INVALID_ARG);
        assert_eq!(RpcSmEnableAllocate(), OK);
        let outer = RpcSmGetThreadHandle(status);
        assert_ne!(outer, 0);
        assert_eq!(RpcSsGetThreadHandle(), outer);
        assert!(RpcSmAllocate(24, ptr::null_mut()).is_null());
        assert!(RpcSmAllocate(usize::MAX, status).is_null());
        assert_eq!(status.read_unaligned(), OUT_OF_MEMORY);

        let block = RpcSmAllocate(17, status);
        assert!(!block.is_null());
        assert_eq!(block as usize % 16, 0);
        assert_eq!(status.read_unaligned(), OK);
        assert_eq!((raw[0], raw[5]), (0xab, 0xab));
        block
            .cast::<u8>()
            .add(1)
            .cast::<u64>()
            .write_unaligned(0x1234_5678);
        assert_eq!(check_block(managed_pair()[1], block as usize, 17), Ok(()));
        assert_eq!(
            check_block(managed_pair()[1], block as usize, 18),
            Err(INVALID_BUFFER)
        );
        assert_eq!(RpcSmFree(block.cast::<u8>().add(1).cast()), INVALID_ARG);

        RpcSsEnableAllocate();
        let inner = RpcSsGetThreadHandle();
        assert_ne!(inner, outer);
        assert_eq!(RpcSmFree(block), INVALID_ARG);
        let inner_block = RpcSsAllocate(0);
        assert!(!inner_block.is_null());
        RpcSsFree(inner_block);
        RpcSsDisableAllocate();
        assert_eq!(RpcSsGetThreadHandle(), outer);
        assert_eq!(RpcSmSetThreadHandle(inner), INVALID_ARG);
        assert_eq!(RpcSsGetThreadHandle(), outer);
        assert_eq!(
            block.cast::<u8>().add(1).cast::<u64>().read_unaligned(),
            0x1234_5678
        );

        assert_eq!(RpcSmFree(block), OK);
        assert_eq!(RpcSmFree(block), INVALID_ARG);
        assert_eq!(
            check_block(managed_pair()[1], block as usize, 1),
            Err(INVALID_BUFFER)
        );
        let other = RpcSsAllocate(17);
        assert_ne!(block, other); // The first block has only been marked.
        assert_eq!(RpcSmDisableAllocate(), OK);
        assert_eq!(RpcSsGetThreadHandle(), 0);
        assert_eq!(RpcSmSetThreadHandle(outer), INVALID_ARG);
        assert_eq!(RpcSmFree(other), INVALID_ARG);
        assert_eq!(RpcSmDisableAllocate(), INVALID_ARG);
        clear_thread_state();
    }
}

#[test]
fn other_threads_require_explicit_sharing_and_cannot_end_the_owner_scope() {
    unsafe {
        clear_thread_state();
        RpcSsEnableAllocate();
        let owner = RpcSsGetThreadHandle();
        let block = RpcSsAllocate(12) as usize;
        let returned = std::thread::spawn(move || {
            let saved = RpcSsGetThreadHandle();
            assert_eq!(saved, 0);
            assert_eq!(RpcSmFree(block as *mut c_void), INVALID_ARG);
            assert_eq!(RpcSmSetThreadHandle(owner), OK);
            assert_eq!(RpcSsGetThreadHandle(), owner);
            assert_eq!(RpcSmDisableAllocate(), INVALID_ARG);
            assert_eq!(RpcSmFree(block as *mut c_void), OK);
            let returned = RpcSsAllocate(24);
            assert!(!returned.is_null());
            returned.cast::<u32>().write_unaligned(0xc001_cafe);
            RpcSsSetThreadHandle(saved);
            assert_eq!(RpcSsGetThreadHandle(), saved);
            returned as usize
        })
        .join()
        .unwrap();
        assert_eq!(RpcSsGetThreadHandle(), owner);
        assert_eq!(RpcSmFree(block as *mut c_void), INVALID_ARG);
        assert_eq!((returned as *const u32).read_unaligned(), 0xc001_cafe);
        assert_eq!(RpcSmFree(returned as *mut c_void), OK);
        RpcSsDisableAllocate();
        clear_thread_state();
    }
}

#[test]
fn a_disabled_borrowed_scope_cannot_be_restored_by_a_nested_disable() {
    unsafe {
        clear_thread_state();
        let (published, handle) = std::sync::mpsc::channel();
        let (borrowed, ready) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || {
            RpcSsEnableAllocate();
            published.send(RpcSsGetThreadHandle()).unwrap();
            ready.recv().unwrap();
            RpcSsDisableAllocate();
        });
        let shared = handle.recv().unwrap();
        assert_eq!(RpcSmSetThreadHandle(shared), OK);
        let block = RpcSsAllocate(24);
        RpcSsEnableAllocate();
        let nested = RpcSsGetThreadHandle();
        borrowed.send(()).unwrap();
        owner.join().unwrap();

        assert_eq!(RpcSmSetThreadHandle(shared), INVALID_ARG);
        assert_eq!(RpcSsGetThreadHandle(), nested);
        RpcSsDisableAllocate();
        assert_eq!(RpcSsGetThreadHandle(), 0);
        assert_eq!(RpcSmFree(block), INVALID_ARG);
        let mut status = OK;
        assert!(RpcSmAllocate(24, &mut status).is_null());
        assert_eq!(status, INVALID_ARG);
        clear_thread_state();
    }
}

#[test]
fn cooperative_handoff_keeps_the_guest_environment_after_worker_exit() {
    use crate::thread;

    unsafe {
        clear_thread_state();
        RpcSsEnableAllocate();
        let handle = RpcSsGetThreadHandle();
        let owner = thread::take_current_thread_context().unwrap();
        let migrated = owner.clone();
        let worker = std::thread::spawn(move || {
            let previous = thread::take_current_thread_context();
            thread::install_current_thread_context(Some(migrated));
            let mut status = -1;
            let seen = RpcSsGetThreadHandle();
            let block = RpcSmAllocate(19, &mut status);
            thread::install_current_thread_context(previous);
            (seen, status, block as usize)
        })
        .join();
        thread::install_current_thread_context(Some(owner));
        let (seen, status, block) = worker.unwrap();
        assert_eq!((seen, status), (handle, OK));
        assert_ne!(block, 0);
        assert_eq!(RpcSsGetThreadHandle(), handle);
        assert_eq!(RpcSmFree(block as *mut c_void), OK);
        RpcSsDisableAllocate();
        clear_thread_state();
    }
}

#[test]
fn teardown_retains_no_handles_from_detached_or_unbalanced_scopes() {
    unsafe {
        clear_thread_state();
        let stale = std::thread::spawn(|| {
            RpcSsEnableAllocate();
            let handle = RpcSsGetThreadHandle();
            assert!(!RpcSsAllocate(13).is_null());
            // Deliberately omit matching Disable to test native TLS cleanup.
            handle
        })
        .join()
        .unwrap();
        assert_eq!(RpcSmSetThreadHandle(stale), INVALID_ARG);

        RpcSsEnableAllocate();
        let saved = RpcSsGetThreadHandle();
        RpcSsSetThreadHandle(0);
        assert_eq!(RpcSsGetThreadHandle(), 0);
        RpcSsSetThreadHandle(saved);
        assert_eq!(RpcSsGetThreadHandle(), saved);
        clear_thread_state();
        assert_eq!(RpcSmSetThreadHandle(saved), INVALID_ARG);
        assert_eq!(RpcSsGetThreadHandle(), 0);
    }
}

#[test]
fn client_pair_swap_is_atomic_and_restores_callable_previous_functions() {
    unsafe {
        clear_thread_state();
        let mut raw = [0x5au8; 18];
        let alloc = raw.as_mut_ptr().add(1).cast::<usize>();
        let free = alloc.add(1);
        let [a, f] = ole_pair();
        assert_eq!(
            RpcSmSwapClientAllocFree(a, f, alloc, ptr::null_mut()),
            INVALID_ARG
        );
        assert_eq!(RpcSmSwapClientAllocFree(a, f, alloc, alloc), INVALID_ARG);
        assert_eq!(RpcSmSetClientAllocFree(f, a), INVALID_ARG);
        assert_eq!(RpcSmSetClientAllocFree(0, f), INVALID_ARG);
        assert_eq!(
            RpcSmSetClientAllocFree(osf_pair()[0], osf_pair()[1]),
            INVALID_ARG
        );
        assert_eq!(RpcSmSetClientAllocFree(managed_pair()[0], f), INVALID_ARG);
        assert_eq!(raw, [0x5a; 18]);
        assert_eq!(environments::client(), default_pair());

        assert_eq!(RpcSmSwapClientAllocFree(a, f, alloc, free), OK);
        assert_eq!(
            storage_callbacks(alloc.read_unaligned(), free.read_unaligned()),
            Ok(default_pair())
        );
        assert_eq!((raw[0], raw[17]), (0x5a, 0x5a));
        assert_eq!(environments::client(), ole_pair());
        let out = NdrRpcSmClientAllocate(15);
        assert!(!out.is_null());
        assert_eq!(crate::heap::size(out), Some(15));
        assert_eq!(RpcSmClientFree(out), OK);

        let [crt_a, crt_f] = default_pair();
        RpcSsSwapClientAllocFree(crt_a, crt_f, alloc, free);
        assert_eq!([alloc.read_unaligned(), free.read_unaligned()], ole_pair());
        let block = NdrRpcSmClientAllocate(8);
        assert_eq!(crate::heap::size(block), Some(8));
        NdrRpcSmClientFree(block);
        RpcSsSetClientAllocFree(a, f);
        RpcSsEnableAllocate();
        assert_eq!(environments::client(), managed_pair());
        RpcSsDisableAllocate();
        assert_eq!(environments::client(), ole_pair());
        clear_thread_state();
        assert_eq!(environments::client(), default_pair());
    }
}

#[test]
fn disabled_osf_client_keeps_its_midl_callbacks_until_enabled() {
    unsafe {
        clear_thread_state();
        let mut raw = [0u8; 402];
        let stub = raw.as_mut_ptr().add(1);
        let mut msg = [0u8; 80];
        let [alloc, free] = ole_pair();
        let desc = [0usize, alloc, free];
        NdrClientInitializeNew(msg.as_mut_ptr(), stub, desc.as_ptr().cast(), 2);
        NdrRpcSmSetClientToOsf(stub);
        let pair = stub.add(120).cast::<ClientPair>();
        assert_eq!(pair.read_unaligned(), [alloc, free]);
        assert_eq!(RpcSsGetThreadHandle(), 0);

        pair.write_unaligned([alloc, 0]);
        assert_eq!(set_client_osf(stub), Err(BAD_STUB_DATA));
        assert_eq!(pair.read_unaligned(), [alloc, 0]);
        pair.write_unaligned([alloc, free]);
        RpcSsEnableAllocate();
        NdrRpcSmSetClientToOsf(stub);
        let [a, f] = pair.read_unaligned();
        assert_eq!(storage_callbacks(a, f), Ok(managed_pair()));
        RpcSsDisableAllocate();
        clear_thread_state();
    }
}

#[test]
fn osf_stub_allocator_uses_active_pair_and_ndr_pointer_free_marks_managed_nodes() {
    unsafe {
        clear_thread_state();
        let mut raw = [0u8; 402];
        let stub = raw.as_mut_ptr().add(1);
        stub.add(119).write(0xcc);
        stub.add(136).write(0xcc);
        assert_eq!(set_client_osf(ptr::null_mut()), Err(BAD_STUB_DATA));
        NdrRpcSmSetClientToOsf(stub);
        let [a, f] = stub.add(120).cast::<ClientPair>().read_unaligned();
        assert_eq!(resolve(a, 0), Some(osf_pair()[0]));
        assert_eq!(resolve(f, 1), Some(osf_pair()[1]));
        assert_eq!((stub.add(119).read(), stub.add(136).read()), (0xcc, 0xcc));
        assert_eq!(storage_callbacks(a, f), Ok(default_pair()));

        RpcSsEnableAllocate();
        assert_eq!(storage_callbacks(a, f), Ok(managed_pair()));
        let memory = NdrAllocate(stub, 13);
        assert!(!memory.is_null());
        assert_eq!(check_block(f, memory as usize, 40), Ok(()));
        assert_eq!(check_block(f, memory as usize, 41), Err(INVALID_BUFFER));
        let node = memory.cast::<u8>().add(16);
        assert_eq!(stub.add(312).cast::<*mut u8>().read_unaligned(), node);
        assert_eq!(node.cast::<[u32; 2]>().read_unaligned(), [0x4d45_4d4c, 16]);
        let pointer = [0x12, 8, 0x08, 0x5c]; // FC_UP, FC_SIMPLE_POINTER, FC_LONG
        NdrPointerFree(stub, memory.cast(), pointer.as_ptr());
        assert_eq!(check_block(f, memory as usize, 1), Err(INVALID_BUFFER));
        assert_eq!(RpcSmFree(memory), INVALID_ARG);
        assert_eq!(RpcSmDisableAllocate(), OK);
        clear_thread_state();
    }
}

#[test]
fn allocator_scopes_own_their_message_and_restore_the_outer_chain() {
    unsafe {
        let mut raw = [0u8; 322];
        let mut inner = [0u8; 321];
        let message = raw.as_mut_ptr().add(1) as usize;
        let second = inner.as_mut_ptr().add(1) as usize;
        stub::set(message, ALLOC, rpc_default_pair());
        stub::set(message, MEMORY_LIST, 0x4567usize);
        let initial = thread_handle();
        install_scope(message, managed_pair()).unwrap();
        let owner = thread_handle();
        assert_ne!(owner, initial);
        let block = NdrAllocate(message as _, 37);
        assert!(!block.is_null());
        let chain = super::super::ndr::read::<usize>(message, MEMORY_LIST).unwrap();
        assert_ne!(chain, 0);
        install_scope(second, managed_pair()).unwrap();
        assert_eq!(disable_stub(message), Err(INVALID_ARG));
        assert_eq!(disable(), Err(INVALID_ARG));
        assert_eq!(free(block), Err(INVALID_ARG));
        disable_stub(second).unwrap();
        assert_eq!(thread_handle(), owner);
        assert_eq!(
            super::super::ndr::read::<usize>(message, MEMORY_LIST),
            Ok(chain)
        );
        assert_eq!(free(block), Ok(()));
        assert_eq!(free(block), Err(INVALID_ARG));
        disable_stub(message).unwrap();
        assert_eq!(thread_handle(), initial);
        assert_eq!(
            super::super::ndr::read::<ClientPair>(message, ALLOC),
            Ok(rpc_default_pair())
        );
        assert_eq!(
            super::super::ndr::read::<usize>(message, MEMORY_LIST),
            Ok(0x4567)
        );
        assert_eq!(disable_stub(message), Err(INVALID_ARG));
        let [alloc, dealloc] = rpc_default_pair();
        let ptr = alloc_callback(alloc, 13).unwrap();
        assert_ne!(ptr, 0);
        check_block(dealloc, ptr, 13).unwrap();
        assert_eq!(check_block(dealloc, ptr, 14), Err(INVALID_BUFFER));
        free_callback(dealloc, ptr).unwrap();
        assert_eq!(check_block(dealloc, ptr, 1), Err(INVALID_BUFFER));
    }
}
