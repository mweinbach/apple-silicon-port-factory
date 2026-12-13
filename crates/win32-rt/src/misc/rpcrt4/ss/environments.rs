//! RPC stub memory lifetimes. Microsoft Learn, RpcSs Memory Management
//! Package and the rpcndr.h RpcSmGetThreadHandle, RpcSmSetThreadHandle,
//! RpcSmFree and RpcSmDisableAllocate contracts.

use super::{Client, ClientPair, INVALID_ARG, OUT_OF_MEMORY};
use crate::thread::{self, defer_lock, ThreadObj};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, Weak};

struct Block {
    // Keep these 16-byte-aligned blocks outside the CRT heap so only
    // the owning environment can release the backing storage.
    _storage: Vec<MaybeUninit<u128>>,
    live_size: Option<usize>,
}

struct Environment {
    stub: Option<super::StubScope>,
    previous: usize,
    client: Client,
    // A client override alone does not enable RpcSmAllocate.
    blocks: Option<HashMap<usize, Block>>,
}

struct ThreadState {
    owner: Weak<ThreadObj>,
    selected: usize,
    owned: HashMap<usize, Environment>,
}

impl ThreadState {
    fn is_live(&self) -> bool {
        // Self-termination clears the TEB. External TerminateThread can
        // clear only pthread, leaving both a live HANDLE and a stale TEB.
        self.owner.upgrade().is_some_and(|thread| {
            thread.teb.load(Ordering::Acquire) != 0 && thread.pthread.load(Ordering::Acquire) != 0
        })
    }
}

#[derive(Default)]
struct Registry {
    last: u32,
    owners: HashMap<usize, u64>,
    threads: HashMap<u64, ThreadState>,
}

impl Registry {
    fn state(&mut self, thread: &Arc<ThreadObj>) -> Result<&mut ThreadState, i32> {
        if !self.threads.contains_key(&thread.obj_id) {
            self.threads.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        }
        Ok(self
            .threads
            .entry(thread.obj_id)
            .or_insert_with(|| ThreadState {
                owner: Arc::downgrade(thread),
                selected: 0,
                owned: HashMap::new(),
            }))
    }

    fn owner(&self, handle: usize) -> Option<u64> {
        let owner = *self.owners.get(&handle)?;
        self.threads.get(&owner)?.is_live().then_some(owner)
    }

    fn current(&self, id: u64) -> usize {
        // Borrowed handles expire immediately when the owner disables
        // the scope or exits, including a forced exit without DLL detach.
        self.threads
            .get(&id)
            .map(|s| s.selected)
            .filter(|&handle| self.owner(handle).is_some())
            .unwrap_or(0)
    }

    fn active(&mut self, id: u64) -> Option<&mut Environment> {
        let handle = self.threads.get(&id)?.selected;
        let owner = self.owner(handle)?;
        self.threads.get_mut(&owner)?.owned.get_mut(&handle)
    }

    fn push(
        &mut self,
        thread: &Arc<ThreadObj>,
        client: Client,
        stub: Option<super::StubScope>,
    ) -> Result<(), i32> {
        let previous = self.current(thread.obj_id);
        let next = self.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        let handle = 0x5250_4353_0000_0000usize | next as usize;
        self.owners.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let state = self.state(thread)?;
        state.owned.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        state.owned.insert(
            handle,
            Environment {
                stub,
                previous,
                client,
                blocks: matches!(client, Client::Managed).then(HashMap::new),
            },
        );
        state.selected = handle;
        self.owners.insert(handle, thread.obj_id);
        self.last = next;
        Ok(())
    }

    fn detach(&mut self, id: u64) -> Option<ThreadState> {
        let state = self.threads.remove(&id)?;
        for handle in state.owned.keys() {
            self.owners.remove(handle);
        }
        Some(state)
    }
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

// ThreadObj moves with the guest TEB between cooperative fiber workers.
// Native TLS only supplies a cleanup fallback for adopted host threads.
struct OnExit(Cell<u64>);
thread_local! {
    static ON_EXIT: OnExit = const { OnExit(Cell::new(0)) };
}

impl Drop for OnExit {
    fn drop(&mut self) {
        let id = self.0.get();
        if id != 0 {
            if let Some(registry) = REGISTRY.get() {
                // Late TLS teardown must not adopt a thread or read ACT_SLOT.
                let state = registry
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .detach(id);
                drop(state);
            }
        }
    }
}

pub(in super::super) fn clear_thread_state() {
    let Some(registry) = REGISTRY.get() else {
        return;
    };
    let Some(thread) = thread::current_thread_object() else {
        return;
    };
    let state = defer_lock(registry).detach(thread.obj_id);
    drop(state);
}

fn with_registry<T>(action: impl FnOnce(&mut Registry, &Arc<ThreadObj>) -> T) -> T {
    let thread = thread::ensure_current_thread_object();
    if thread.pthread.load(Ordering::Acquire) == unsafe { libc::pthread_self() as usize } {
        ON_EXIT.with(|guard| guard.0.set(thread.obj_id));
    }
    let mut registry = defer_lock(REGISTRY.get_or_init(Default::default));
    let previous_threads = registry.threads.len();
    let result = action(&mut registry, &thread);
    // Normal exits detach explicitly. Reclaim one abandoned thread per
    // new registration without scanning the whole table on each allocation.
    if registry.threads.len() > previous_threads {
        let expired = registry
            .threads
            .iter()
            .find_map(|(&id, state)| (!state.is_live()).then_some(id));
        let retired = expired.and_then(|id| registry.detach(id));
        drop(registry);
        drop(retired);
    }
    result
}

pub(in super::super) fn enable() -> Result<(), i32> {
    with_registry(|registry, thread| registry.push(thread, Client::Managed, None))
}

pub(super) fn push_stub(scope: super::StubScope) -> Result<(), i32> {
    with_registry(|registry, thread| registry.push(thread, Client::Managed, Some(scope)))
}

pub(super) fn pop_stub(message: usize) -> Result<super::StubScope, i32> {
    pop(Some(message))?.ok_or(INVALID_ARG)
}

pub(in super::super) fn disable() -> Result<(), i32> {
    pop(None).map(|_| ())
}

fn pop(message: Option<usize>) -> Result<Option<super::StubScope>, i32> {
    let retired = with_registry(|registry, thread| {
        let handle = registry.current(thread.obj_id);
        let state = registry
            .threads
            .get_mut(&thread.obj_id)
            .ok_or(INVALID_ARG)?;
        // Borrowers can allocate and mark nodes. Only the matching enable
        // scope owns the storage and can end the environment.
        let env = state.owned.get(&handle).ok_or(INVALID_ARG)?;
        if env.blocks.is_none() || env.stub.map(|scope| scope.message) != message {
            return Err(INVALID_ARG);
        }
        state.selected = env.previous;
        registry.owners.remove(&handle);
        state.owned.remove(&handle).ok_or(INVALID_ARG)
    })?;
    Ok(retired.stub)
}

pub(in super::super) fn thread_handle() -> usize {
    with_registry(|registry, thread| registry.current(thread.obj_id))
}

pub(in super::super) fn set_thread(handle: usize) -> Result<(), i32> {
    with_registry(|registry, thread| {
        if handle != 0 && registry.owner(handle).is_none() {
            return Err(INVALID_ARG);
        }
        registry.state(thread)?.selected = handle;
        Ok(())
    })
}

pub(super) fn client() -> ClientPair {
    with_registry(|registry, thread| {
        registry
            .active(thread.obj_id)
            .map_or(Client::Crt, |e| e.client)
            .pair()
    })
}

pub(super) fn replace_client(pair: ClientPair) -> Result<Client, i32> {
    let supplied = Client::Supplied(pair);
    with_registry(|registry, thread| {
        if let Some(env) = registry.active(thread.obj_id) {
            return Ok(std::mem::replace(&mut env.client, supplied));
        }
        registry.push(thread, supplied, None)?;
        Ok(Client::Crt)
    })
}

pub(in super::super) fn allocate(size: usize) -> Result<*mut c_void, i32> {
    with_registry(|registry, thread| {
        let blocks = registry
            .active(thread.obj_id)
            .and_then(|e| e.blocks.as_mut())
            .ok_or(INVALID_ARG)?;
        let mut storage = Vec::<MaybeUninit<u128>>::new();
        let count = size.max(1).div_ceil(size_of::<u128>());
        blocks.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        storage
            .try_reserve_exact(count)
            .map_err(|_| OUT_OF_MEMORY)?;
        let address = storage.as_mut_ptr() as usize;
        blocks.insert(
            address,
            Block {
                _storage: storage,
                live_size: Some(size),
            },
        );
        Ok(address as *mut c_void)
    })
}

pub(super) fn check_or_mark(address: usize, minimum: usize, retire: bool) -> Result<(), i32> {
    with_registry(|registry, thread| {
        let block = registry
            .active(thread.obj_id)
            .and_then(|e| e.blocks.as_mut())
            .and_then(|blocks| blocks.get_mut(&address))
            .ok_or(INVALID_ARG)?;
        if block.live_size.is_none_or(|size| size < minimum) {
            return Err(INVALID_ARG);
        }
        if retire {
            block.live_size = None;
        }
        Ok(())
    })
}
