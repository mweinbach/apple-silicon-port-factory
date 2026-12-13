//! Ownership of the single public reference to each grouped threadpool object.
//! Individual close and group drain take that reference by removing its entry.

use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Work,
    Simple,
    Timer,
    Wait,
    Io,
}

struct Member {
    kind: Kind,
    context: usize,
    cancel_cb: usize,
}

#[derive(Default)]
pub(super) struct Group {
    members: Mutex<HashMap<usize, Member>>,
}

#[derive(Default)]
pub(super) struct Membership {
    pub(super) route: Route,
    pub(super) finalizer: usize,
    pub(super) long_function: bool,
    _library: Option<CallbackLibrary>,
    closing: std::sync::atomic::AtomicBool,
    group: Option<Arc<Group>>,
    cancel_cb: usize,
}

// SetThreadpoolCallbackLibrary keeps the module loaded until the *last*
// object reference goes away, including callbacks already running and
// cleanup-group cancellation. Never dereference a supplied HMODULE.
struct CallbackLibrary {
    loader: &'static dyn crate::LoaderOps,
    base: usize,
}

impl Drop for CallbackLibrary {
    fn drop(&mut self) {
        let last_error = crate::teb::last_error();
        self.loader.free_library(self.base);
        crate::teb::set_last_error(last_error);
    }
}

pub(super) fn valid_environment_callback(addr: usize) -> bool {
    use crate::kernel32::memory;
    if addr == 0 {
        return true;
    }
    if crate::is_unregistered_host_text(addr) || memory::inaccessible(addr, 1, false).is_some() {
        return false;
    }
    let Some(info) = memory::query(addr) else {
        return false;
    };
    if info.state != memory::MEM_COMMIT
        || info.protect
            & (memory::PAGE_EXECUTE
                | memory::PAGE_EXECUTE_READ
                | memory::PAGE_EXECUTE_READWRITE
                | memory::PAGE_EXECUTE_WRITECOPY)
            == 0
    {
        return false;
    }
    // Embedders without a guest dispatcher use native callback addresses.
    !crate::has_guest_dispatcher()
        || memory::is_guest_exec_vm_addr(addr)
        || (info.ty == memory::MEM_IMAGE
            && crate::try_loader().is_some_and(|loader| {
                loader.is_guest_pe_code(addr) && loader.is_module_live(info.allocation_base)
            }))
}

impl Membership {
    pub(super) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    pub(super) unsafe fn from_env(env: *mut c_void) -> Option<Self> {
        if env.is_null() {
            return Some(Self::default());
        }
        // Snapshot the shared V1/V3 prefix before taking any references.
        // Valid guest memory can share a host page with a guarded sibling.
        let mut bytes = [0u8; 64];
        if !crate::kernel32::memory::guest_io_accessible(env as usize, bytes.len(), false)
            || crate::kernel32::memory::read_guest_io_bytes(env.cast(), &mut bytes).is_err()
        {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return None;
        }
        // V1 and V3 share the Win64 prefix: Version, Pool, CleanupGroup, CancelCallback.
        let env = bytes.as_ptr();
        let ptr = env.add(16).cast::<*mut Group>().read_unaligned();
        let group = if ptr.is_null() {
            None
        } else if let Some(group) = GROUPS.pin(ptr) {
            Some(group)
        } else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return None;
        };
        let priority = match env.cast::<u32>().read_unaligned() {
            1 => 1,
            3 => env.add(60).cast::<u32>().read_unaligned(),
            _ => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return None;
            }
        };
        let flags = env.add(56).cast::<u32>().read_unaligned();
        let has_activation = env.add(40).cast::<usize>().read_unaligned() != 0;
        if flags & !1 != 0 || has_activation {
            log::warn!(
                "CreateThreadpool callback environment unsupported (flags={flags:#x}, activation context={has_activation})"
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return None;
        }
        let cancel_cb = env.add(24).cast::<usize>().read_unaligned();
        let finalizer = env.add(48).cast::<usize>().read_unaligned();
        if !valid_environment_callback(finalizer)
            || (group.is_some() && !valid_environment_callback(cancel_cb))
        {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return None;
        }
        let base = env.add(32).cast::<usize>().read_unaligned();
        let library = if base == 0 {
            None
        } else if let Some(loader) = crate::try_loader().filter(|l| l.add_ref_module(base, false)) {
            Some(CallbackLibrary { loader, base })
        } else {
            crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return None;
        };
        let pool = env.add(8).cast::<*mut c_void>().read_unaligned();
        let route = match Route::from_env(pool, priority) {
            Ok(route) => route,
            Err(error) => {
                crate::teb::set_last_error(error);
                return None;
            }
        };
        Some(Self {
            route,
            finalizer,
            long_function: flags & 1 != 0,
            _library: library,
            closing: std::sync::atomic::AtomicBool::new(false),
            group,
            cancel_cb,
        })
    }

    pub(super) fn register(&self, addr: usize, kind: Kind, ctx: SendPtr) {
        if let Some(group) = &self.group {
            group.members.lock().unwrap().insert(
                addr,
                Member {
                    kind,
                    context: ctx.0 as usize,
                    cancel_cb: self.cancel_cb,
                },
            );
        }
    }

    pub(super) fn take(&self, addr: usize) -> bool {
        self.group
            .as_ref()
            .is_none_or(|g| g.members.lock().unwrap().remove(&addr).is_some())
            && !self.closing.swap(true, Ordering::AcqRel)
    }
}

enum Owned {
    Work(Arc<TpWork>),
    Timer(Arc<TpTimer>),
    Wait(Arc<TpWait>),
    Io(Arc<TpIo>),
}

impl Kind {
    fn retire(self, addr: usize) -> Option<Owned> {
        let object = match self {
            Kind::Work => Owned::Work(WORKS.retire(addr)?),
            Kind::Simple => Owned::Work(SIMPLE.retire(addr)?),
            Kind::Timer => Owned::Timer(TIMERS.retire(addr)?),
            Kind::Wait => Owned::Wait(WAITS.retire(addr)?),
            Kind::Io => Owned::Io(IOS.retire(addr)?),
        };
        let membership = match &object {
            Owned::Work(work) => &work.membership,
            Owned::Timer(timer) => &timer.membership,
            Owned::Wait(wait) => &wait.membership,
            Owned::Io(io) => &io.membership,
        };
        membership.closing.store(true, Ordering::Release);
        Some(object)
    }
}

impl Group {
    pub(super) unsafe fn drain(&self, cancel: BOOL, cleanup_context: *mut c_void) {
        let members = std::mem::take(&mut *self.members.lock().unwrap());
        // Retire every public token before waiting or invoking callbacks.
        // These references remain pinned even if a guest double-closes one.
        let mut members: Vec<_> = members
            .into_iter()
            .filter_map(|(addr, member)| Some((addr, member.kind.retire(addr)?, member)))
            .collect();
        // First disarm producers and cancel queued jobs for the entire group. Waiting for
        // one callback here could let pending callbacks on another member start.
        for (addr, object, member) in &mut members {
            let addr = *addr;
            match object {
                Owned::Work(work) if cancel != 0 => {
                    let removed = work.membership.route.cancel(addr, &work.pending);
                    if matches!(member.kind, Kind::Simple) && removed == 0 {
                        // A one-shot callback that already started closes itself on return.
                        member.cancel_cb = 0;
                    }
                }
                Owned::Timer(t) => {
                    let mut state = t.state.lock().unwrap();
                    state.1 = false;
                    if cancel != 0 {
                        t.generation.fetch_add(1, Ordering::AcqRel);
                    }
                    drop(state);
                    timers()
                        .heap
                        .lock()
                        .unwrap()
                        .retain(|e| Arc::as_ptr(&e.timer) as usize != addr);
                    if cancel != 0 {
                        t.membership.route.cancel(addr, &t.pending);
                    }
                }
                Owned::Wait(w) => {
                    if cancel != 0 {
                        w.generation.fetch_add(1, Ordering::AcqRel);
                    }
                    disarm_wait(wait_dispatcher(), Arc::as_ptr(w));
                    if cancel != 0 {
                        w.membership.route.cancel(addr, &w.pending);
                    }
                }
                Owned::Io(io) if cancel != 0 => io.cancel_callbacks(true),
                _ => {}
            }
        }

        for (_, object, member) in members {
            match &object {
                Owned::Work(work) => work.pending.wait_zero(),
                Owned::Wait(wait) => wait.pending.wait_zero(),
                Owned::Timer(timer) => timer.pending.wait_zero(),
                Owned::Io(io) => {
                    wait_for_io(io, false, true);
                    io.release_binding();
                }
            }
            if cancel != 0 && member.cancel_cb != 0 {
                invoke_callback(
                    member.cancel_cb,
                    [member.context as u64, cleanup_context as u64, 0, 0],
                );
            }
        }
    }
}
