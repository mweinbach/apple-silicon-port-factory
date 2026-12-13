//! The ISource<agent_status> view of agent's embedded overwrite_buffer.
//! MSVC agents.h defines ISource, ITarget, source_block and message<T>.
//! VC10's ITarget predates supports_anonymous_source. Its link and unlink
//! slots are 3 and 4, instead of 4 and 5. The source slots do not change.
//!
//! Only the source vptr is guest-visible here. Borrowed messages stay alive
//! during propagation and reservation. Accept and consume transfer separate
//! heap objects to the guest, each with a new runtime identity.

use super::super::{concrt_alloc, concrt_free, NEXT_RUNTIME_OBJECT_ID};
use super::{records, virtual_method, Phase};
use crate::misc::msvcp140::rtti::Table;
use crate::ucrt::cxx::{
    throw_concurrency_failure, throw_std_failure, ConcurrencyFailure, StdFailure,
};
use crate::Ptr;
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

type Object = *mut c_void;

static SOURCE: Table<10, 2> = Table::new(
    &raw const SOURCE,
    [
        b".?AV?$overwrite_buffer@W4agent_status@Concurrency@@@Concurrency@@",
        b".?AV?$ISource@W4agent_status@Concurrency@@@Concurrency@@",
    ],
    [
        Ptr(source_dtor as *const ()),
        Ptr(link as *const ()),
        Ptr(unlink as *const ()),
        Ptr(unlink_all as *const ()),
        Ptr(accept as *const ()),
        Ptr(reserve as *const ()),
        Ptr(consume as *const ()),
        Ptr(release as *const ()),
        Ptr(acquire_ref as *const ()),
        Ptr(release_ref as *const ()),
    ],
);

static MESSAGE: Table<2, 2> = Table::new(
    &raw const MESSAGE,
    [
        b".?AV?$message@W4agent_status@Concurrency@@@Concurrency@@",
        b".?AV_Runtime_object@details@Concurrency@@",
    ],
    [Ptr(get_id as *const ()), Ptr(message_dtor as *const ())],
);

#[repr(C)]
struct Message {
    table: usize,
    id: i32,
    reserved: i32,
    phase: i32,
    padding: i32,
    next: usize,
    references: AtomicI32,
    tail: i32,
}

const _: () = {
    assert!(size_of::<Message>() == 40);
    assert!(std::mem::offset_of!(Message, id) == 8);
    assert!(std::mem::offset_of!(Message, phase) == 16);
    assert!(std::mem::offset_of!(Message, references) == 32);
};

impl Message {
    fn new(phase: i32, references: i32) -> Self {
        Self {
            table: MESSAGE.slots.as_ptr() as usize,
            id: NEXT_RUNTIME_OBJECT_ID.fetch_add(2, Ordering::Relaxed),
            reserved: 0,
            phase,
            padding: 0,
            next: 0,
            references: AtomicI32::new(references),
            tail: 0,
        }
    }

    unsafe fn transfer(phase: i32) -> *mut Message {
        let out = concrt_alloc(size_of::<Self>()).cast::<Self>();
        out.write_unaligned(Self::new(phase, 0));
        out
    }
}

unsafe extern "win64" fn get_id(this: *const Message) -> i32 {
    addr_of!((*this).id).read_unaligned()
}

unsafe extern "win64" fn message_dtor(this: *mut Message, flags: u32) -> *mut Message {
    if flags & 1 != 0 {
        concrt_free(this.cast());
    }
    this
}

struct State {
    // A callback may reenter this source to reserve or unlink. Keep target
    // calls serialized across threads without holding a mutex in guest code.
    caller: Option<std::thread::ThreadId>,
    depth: usize,
    closing: bool,
    refs: usize,
    revision: u64,
    targets: Vec<usize>,
    message: Arc<Message>,
    reservation: Option<(usize, Arc<Message>)>,
}

impl State {
    fn relinquish(&mut self) {
        if let Some((_, message)) = self.reservation.take() {
            message.references.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

pub(super) struct Port {
    address: usize,
    link_slot: usize,
    state: Mutex<State>,
    changed: Condvar,
}

struct Entry<'a>(&'a Port);

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.depth -= 1;
        if state.depth == 0 {
            state.caller = None;
            self.0.changed.notify_all();
        }
    }
}

impl Port {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn enter(&self) -> Entry<'_> {
        let me = std::thread::current().id();
        let mut state = self.state();
        while state.caller.is_some_and(|id| id != me) {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.caller = Some(me);
        state.depth += 1;
        Entry(self)
    }

    unsafe fn notify(&self, target: usize, slot: usize) {
        let callback = virtual_method(target, slot);
        if callback != 0 {
            crate::call_guest8(
                callback,
                target as u64,
                self.address as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }

    unsafe fn offer(&self, target: usize, message: &Arc<Message>) {
        {
            let state = self.state();
            if state.closing
                || !state.targets.contains(&target)
                || !Arc::ptr_eq(message, &state.message)
            {
                return;
            }
        }
        let propagate = virtual_method(target, 1);
        if propagate != 0 {
            crate::call_guest8(
                propagate,
                target as u64,
                Arc::as_ptr(message) as u64,
                self.address as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }

    unsafe fn publish(&self, revision: u64, phase: Phase) {
        let _entry = self.enter();
        let (targets, message) = {
            let mut state = self.state();
            if state.closing || state.revision >= revision {
                return;
            }
            state.revision = revision;
            state.message.references.fetch_sub(1, Ordering::Relaxed);
            state.message = Arc::new(Message::new(phase as i32, 1));
            (state.targets.clone(), state.message.clone())
        };
        for target in targets {
            self.offer(target, &message);
        }
    }

    unsafe fn disconnect(&self, target: usize) {
        let mut state = self.state();
        if let Some(pos) = state.targets.iter().position(|&t| t == target) {
            state.targets.remove(pos);
            drop(state);
            self.notify(target, self.link_slot + 1);
        }
    }

    unsafe fn disconnect_all(&self) {
        let targets = self.state().targets.clone();
        for target in targets {
            self.disconnect(target);
        }
    }

    pub(super) unsafe fn shutdown(&self) {
        {
            let _entry = self.enter();
            let mut state = self.state();
            if state.closing {
                return;
            }
            state.closing = true;
            drop(state);
            self.disconnect_all();
        }
        let mut state = self.state();
        while state.refs != 0 {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.relinquish();
    }
}

pub(super) struct Update {
    pub(super) port: Arc<Port>,
    pub(super) revision: u64,
    pub(super) phase: Phase,
}

pub(super) unsafe fn publish(update: Option<Update>) {
    if let Some(update) = update {
        update.port.publish(update.revision, update.phase);
    }
}

pub(super) unsafe fn get(this: Object, vc10: bool) -> Object {
    crate::com::register_static_ptr_slice(&SOURCE.slots);
    crate::com::register_static_ptr_slice(&MESSAGE.slots);
    let mut registry = records();
    let Some(record) = registry.get_mut(&(this as usize)) else {
        return null_mut();
    };
    let out = this.cast::<u8>().add(8).cast::<c_void>();
    if record.port.is_none() {
        out.cast::<*const Ptr>()
            .write_unaligned(SOURCE.slots.as_ptr());
        record.port = Some(Arc::new(Port {
            address: out as usize,
            link_slot: if vc10 { 3 } else { 4 },
            state: Mutex::new(State {
                caller: None,
                depth: 0,
                closing: false,
                refs: 0,
                revision: record.revision,
                targets: Vec::new(),
                message: Arc::new(Message::new(record.phase as i32, 1)),
                reservation: None,
            }),
            changed: Condvar::new(),
        }));
    }
    out
}

fn find(source: Object) -> Option<Arc<Port>> {
    let key = (source as usize).checked_sub(8)?;
    records().get(&key)?.port.clone()
}

unsafe fn check_target(target: Object) {
    if target.is_null() {
        throw_std_failure(StdFailure::InvalidArgument, c"_PTarget".as_ptr());
    }
}

unsafe extern "win64" fn source_dtor(source: Object, _flags: u32) -> Object {
    // This is an embedded subobject. Only the outer agent owns its storage.
    if let Some(port) = find(source) {
        port.shutdown();
    }
    source
}

unsafe extern "win64" fn link(source: Object, target: Object) {
    check_target(target);
    let Some(port) = find(source) else { return };
    let entry = port.enter();
    let mut state = port.state();
    if state.closing {
        return;
    }
    if state.targets.contains(&(target as usize)) {
        drop(state);
        drop(entry);
        drop(port);
        throw_concurrency_failure(ConcurrencyFailure::InvalidLinkTarget, Some(c"_Link"));
    }
    state.targets.push(target as usize);
    let message = state.message.clone();
    drop(state);
    port.notify(target as usize, port.link_slot);
    port.offer(target as usize, &message);
}

unsafe extern "win64" fn unlink(source: Object, target: Object) {
    check_target(target);
    if let Some(port) = find(source) {
        let _entry = port.enter();
        port.disconnect(target as usize);
    }
}

unsafe extern "win64" fn unlink_all(source: Object) {
    if let Some(port) = find(source) {
        let _entry = port.enter();
        port.disconnect_all();
    }
}

unsafe extern "win64" fn accept(source: Object, id: i32, target: Object) -> *mut Message {
    check_target(target);
    let Some(port) = find(source) else {
        return null_mut();
    };
    let state = port.state();
    if state.message.id != id || state.closing {
        return null_mut();
    }
    let phase = state.message.phase;
    drop(state);
    drop(port);
    Message::transfer(phase)
}

unsafe extern "win64" fn reserve(source: Object, id: i32, target: Object) -> u8 {
    check_target(target);
    let Some(port) = find(source) else { return 0 };
    let mut state = port.state();
    if state.reservation.is_some() || state.closing || state.message.id != id {
        return 0;
    }
    state.message.references.fetch_add(1, Ordering::Relaxed);
    state.reservation = Some((target as usize, state.message.clone()));
    1
}

fn relinquish(source: Object, id: i32, target: Object) -> Result<Option<i32>, ConcurrencyFailure> {
    let port = find(source).ok_or(ConcurrencyFailure::BadTarget)?;
    let mut state = port.state();
    let Some((owner, message)) = &state.reservation else {
        return Err(ConcurrencyFailure::BadTarget);
    };
    if *owner != target as usize {
        return Err(ConcurrencyFailure::BadTarget);
    }
    if message.id != id {
        return Ok(None);
    }
    let phase = message.phase;
    state.relinquish();
    Ok(Some(phase))
}

unsafe extern "win64" fn consume(source: Object, id: i32, target: Object) -> *mut Message {
    check_target(target);
    match relinquish(source, id, target) {
        Ok(Some(phase)) => Message::transfer(phase),
        Ok(None) => null_mut(),
        Err(error) => throw_concurrency_failure(error, None),
    }
}

unsafe extern "win64" fn release(source: Object, id: i32, target: Object) {
    check_target(target);
    match relinquish(source, id, target) {
        Ok(Some(_)) => (),
        Ok(None) => throw_concurrency_failure(ConcurrencyFailure::MessageNotFound, None),
        Err(error) => throw_concurrency_failure(error, None),
    }
}

unsafe extern "win64" fn acquire_ref(source: Object, _target: Object) {
    if let Some(port) = find(source) {
        let mut state = port.state();
        if !state.closing {
            state.refs += 1;
        }
    }
}

unsafe extern "win64" fn release_ref(source: Object, target: Object) {
    if let Some(port) = find(source) {
        let mut state = port.state();
        if state
            .reservation
            .as_ref()
            .is_some_and(|(owner, _)| *owner == target as usize)
        {
            state.relinquish();
        }
        state.refs = state.refs.saturating_sub(1);
        port.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{cancel, ctor, dtor};
    use super::*;

    #[repr(C)]
    struct Sink {
        table: *const Ptr,
        source: Object,
        id: i32,
        phase: i32,
    }

    unsafe extern "win64" fn connect(target: *mut Sink, source: Object) {
        std::ptr::addr_of_mut!((*target).source).write_unaligned(source);
        acquire_ref(source, target.cast());
    }

    unsafe extern "win64" fn disconnect(target: *mut Sink, source: Object) {
        std::ptr::addr_of_mut!((*target).source).write_unaligned(null_mut());
        release_ref(source, target.cast());
    }

    unsafe extern "win64" fn receive(
        target: *mut Sink,
        msg: *const Message,
        source: Object,
    ) -> i32 {
        if addr_of!((*target).source).read_unaligned() != source {
            return 3;
        }
        std::ptr::addr_of_mut!((*target).id).write_unaligned(get_id(msg));
        let phase = addr_of!((*msg).phase).read_unaligned();
        std::ptr::addr_of_mut!((*target).phase).write_unaligned(phase);
        1 // declined, even a declined offer remains readable
    }

    #[test]
    fn overwrite_status_reservation_survives_an_update_and_detaches_on_destruction() {
        unsafe {
            for legacy in [true, false] {
                let mut bytes = [0x95u8; 18];
                let object = ctor(bytes.as_mut_ptr().add(1).cast());
                let source = get(object, legacy);
                assert_eq!(source, object.cast::<u8>().add(8).cast());
                assert_eq!(get(object, legacy), source);
                let mut slots = [Ptr(std::ptr::null()); 7];
                slots[1] = Ptr(receive as *const ());
                slots[if legacy { 3 } else { 4 }] = Ptr(connect as *const ());
                slots[if legacy { 4 } else { 5 }] = Ptr(disconnect as *const ());
                let mut sink = Sink {
                    table: slots.as_ptr(),
                    source: null_mut(),
                    id: -1,
                    phase: -1,
                };
                let target = std::ptr::from_mut(&mut sink).cast();
                link(source, target);
                assert_eq!(sink.source, source);
                assert_eq!(sink.phase, 0);
                let first = sink.id;
                assert_eq!(reserve(source, first, target), 1);
                assert_eq!(reserve(source, first, target), 0);
                assert_eq!(cancel(object), 1);
                assert_eq!(sink.phase, 4);
                assert_ne!(sink.id, first);
                assert!(accept(source, first, target).is_null());
                assert!(consume(source, sink.id, target).is_null());
                let old = consume(source, first, target);
                assert!(!old.is_null());
                assert_ne!(get_id(old), first);
                assert_eq!(addr_of!((*old).phase).read_unaligned(), 0);
                message_dtor(old, 1);
                let current = accept(source, sink.id, target);
                assert!(!current.is_null());
                assert_eq!(addr_of!((*current).phase).read_unaligned(), 4);
                message_dtor(current, 1);
                assert_eq!(reserve(source, sink.id, target), 1);
                release(source, sink.id, target);
                assert_eq!(reserve(source, sink.id, target), 1);
                unlink_all(source);
                assert!(sink.source.is_null());
                link(source, target);
                assert_eq!(reserve(source, sink.id, target), 1);
                dtor(object);
                assert!(sink.source.is_null());
                assert!(get(object, legacy).is_null());
                assert_eq!((bytes[0], bytes[17]), (0x95, 0x95));
            }
        }
    }
}
