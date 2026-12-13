//! Scheduler ABI support from Wine 12.0-rc2 dlls/msvcrt/concurrency.c,
//! Copyright 2017 Piotr Caban (LGPL-2.1-or-later). ScheduleGroup method
//! order and implicit task references are specified by MSVC 14.16
//! include/concrt.h, class ScheduleGroup, and Microsoft Learn's
//! ScheduleGroup::ScheduleTask documentation.

use super::{
    current_scheduler_get, enqueue_task, scheduler_attach, scheduler_create,
    scheduler_create_schedule_group, scheduler_get_num_vprocs, scheduler_get_policy, scheduler_id,
    scheduler_reference, scheduler_register_shutdown_event, scheduler_release,
    scheduler_schedule_task, scheduler_vector_dtor, throw_concrt_error, SchedulerPolicy,
    ThreadScheduler,
};
use crate::misc::msvcp140::rtti::Table;
use crate::{types::HANDLE, Ptr};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

// VC10 has no placement overloads. Its CreateScheduleGroup and ScheduleTask
// slots are 8 and 9. VC11+ instead put CreateScheduleGroup(location&) and
// CreateScheduleGroup() there. Always return the same embedded interface
// for a given scheduler, and keep all state and reference counts in its owner.
#[repr(C)]
pub(super) struct Vc100 {
    vtable: *const Ptr,
}

impl Vc100 {
    pub(super) fn new() -> Self {
        Self {
            vtable: VC100_TABLE.slots.as_ptr(),
        }
    }
}

static VC100_TABLE: Table<10, 3> = Table::new(
    &raw const VC100_TABLE,
    [
        b".?AVThreadScheduler@details@Concurrency@@",
        b".?AVSchedulerBase@details@Concurrency@@",
        b".?AVScheduler@Concurrency@@",
    ],
    [
        Ptr(dtor as *const ()),
        Ptr(id as *const ()),
        Ptr(vproc_count as *const ()),
        Ptr(policy as *const ()),
        Ptr(reference as *const ()),
        Ptr(release as *const ()),
        Ptr(register_shutdown as *const ()),
        Ptr(attach as *const ()),
        Ptr(create_group as *const ()),
        Ptr(schedule as *const ()),
    ],
);

unsafe fn view(s: *mut ThreadScheduler) -> *mut c_void {
    if s.is_null() {
        return null_mut();
    }
    crate::com::register_static_ptr_slice(&VC100_TABLE.slots);
    addr_of_mut!((*s).vc100).cast()
}

unsafe fn owner(this: *mut Vc100) -> *mut ThreadScheduler {
    if this.is_null() {
        return null_mut();
    }
    this.byte_sub(std::mem::offset_of!(ThreadScheduler, vc100))
        .cast()
}

pub(in crate::misc) unsafe extern "win64" fn scheduler_create_vc100(
    policy: *const SchedulerPolicy,
) -> *mut c_void {
    view(scheduler_create(policy))
}

pub(in crate::misc) unsafe extern "win64" fn current_scheduler_get_vc100() -> *mut c_void {
    view(current_scheduler_get())
}

unsafe extern "win64" fn dtor(this: *mut Vc100, flags: u32) -> *mut Vc100 {
    scheduler_vector_dtor(owner(this), flags);
    this
}

unsafe extern "win64" fn id(this: *mut Vc100) -> u32 {
    scheduler_id(owner(this))
}

unsafe extern "win64" fn vproc_count(this: *mut Vc100) -> u32 {
    scheduler_get_num_vprocs(owner(this))
}

unsafe extern "win64" fn policy(
    this: *mut Vc100,
    out: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    scheduler_get_policy(owner(this), out)
}

unsafe extern "win64" fn reference(this: *mut Vc100) -> u32 {
    scheduler_reference(owner(this))
}

unsafe extern "win64" fn release(this: *mut Vc100) -> u32 {
    scheduler_release(owner(this))
}

unsafe extern "win64" fn register_shutdown(this: *mut Vc100, event: HANDLE) {
    scheduler_register_shutdown_event(owner(this), event);
}

unsafe extern "win64" fn attach(this: *mut Vc100) {
    scheduler_attach(owner(this));
}

unsafe extern "win64" fn create_group(this: *mut Vc100) -> *mut c_void {
    scheduler_create_schedule_group(owner(this))
}

unsafe extern "win64" fn schedule(this: *mut Vc100, proc: usize, data: *mut c_void) {
    scheduler_schedule_task(owner(this), proc, data);
}

#[repr(C)]
pub(super) struct Group {
    vtable: *const Ptr,
    refs: AtomicU32,
    id: u32,
    scheduler: *mut ThreadScheduler,
}

static GROUP_TABLE: Table<5, 1> = Table::new(
    &raw const GROUP_TABLE,
    [b".?AVScheduleGroup@Concurrency@@"],
    [
        Ptr(group_schedule as *const ()),
        Ptr(group_id as *const ()),
        Ptr(group_reference as *const ()),
        Ptr(group_release as *const ()),
        Ptr(group_dtor as *const ()),
    ],
);

pub(super) unsafe fn new_group(scheduler: *mut ThreadScheduler) -> *mut c_void {
    if scheduler.is_null() {
        return null_mut();
    }
    static NEXT: AtomicU32 = AtomicU32::new(1);
    crate::com::register_static_ptr_slice(&GROUP_TABLE.slots);
    scheduler_reference(scheduler);
    let group = Group {
        vtable: GROUP_TABLE.slots.as_ptr(),
        refs: AtomicU32::new(1),
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        scheduler,
    };
    Box::into_raw(Box::new(group)).cast()
}

pub(super) unsafe extern "win64" fn group_id(this: *const Group) -> u32 {
    if this.is_null() {
        u32::MAX
    } else {
        (*this).id
    }
}

pub(super) unsafe extern "win64" fn group_reference(this: *mut Group) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

pub(super) unsafe extern "win64" fn group_release(this: *mut Group) -> u32 {
    if this.is_null() {
        return 0;
    }
    let refs = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if refs == 0 {
        group_dtor(this, 1);
    }
    refs
}

unsafe extern "win64" fn group_dtor(this: *mut Group, flags: u32) -> *mut Group {
    if !this.is_null() {
        scheduler_release((*this).scheduler);
        if flags & 1 != 0 {
            drop(Box::from_raw(this));
        }
    }
    this
}

unsafe extern "win64" fn group_schedule(this: *mut Group, proc: usize, data: *mut c_void) {
    if this.is_null() || proc == 0 {
        return;
    }
    if !enqueue_task((*this).scheduler, proc, data, this) {
        throw_concrt_error("scheduler_resource_allocation_error");
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        context_schedule_group_id, current_scheduler_detach, current_scheduler_id,
        scheduler_policy_dtor, task_context, task_scheduler,
    };
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Duration;

    macro_rules! slot {
        ($object:expr, $index:literal, $ty:ty) => {{
            let table = $object.cast::<*const Ptr>().read_unaligned();
            let method = table.add($index).read_unaligned().0;
            std::mem::transmute::<*const (), $ty>(method)
        }};
    }

    struct Probe {
        sent: Sender<(u32, u32)>,
        wait: Receiver<()>,
    }

    unsafe extern "win64" fn callback(arg: *mut c_void) {
        let state = Box::from_raw(arg.cast::<Probe>());
        let _ = state
            .sent
            .send((current_scheduler_id(), context_schedule_group_id()));
        let _ = state.wait.recv_timeout(Duration::from_secs(5));
    }

    #[test]
    fn context_balances_nested_oversubscription_and_one_early_peer_wake() {
        use super::super::{
            context_block, context_current_context, context_oversubscribe, ext_ctx_is_sync_blocked,
            ext_ctx_unblock, try_get_current_context, ExternalContext,
        };
        unsafe {
            let context = context_current_context();
            for begin in [1, 1, 0, 0] {
                context_oversubscribe(begin);
            }
            assert_eq!((*context).oversubscribe_depth.load(Ordering::Relaxed), 0);
            let address = context as usize;
            std::thread::spawn(move || {
                assert!(try_get_current_context().is_none());
                ext_ctx_unblock(address as *mut ExternalContext);
                assert!(try_get_current_context().is_none());
            })
            .join()
            .unwrap();
            assert_eq!(*(*context).block_state.lock().unwrap(), 1);
            // The earlier wake is a credit. The owner must consume it
            // without waiting for another thread or remaining blocked.
            context_block();
            assert_eq!(ext_ctx_is_sync_blocked(context), 0);
            assert_eq!(*(*context).block_state.lock().unwrap(), 0);
        }
    }

    #[test]
    fn worker_ids_follow_nested_attachments_and_do_not_escape_the_callback() {
        use super::super::{
            context_current_context, context_virtual_processor_id, run_scheduled_task,
            ScheduledTaskPayload,
        };
        struct Observation {
            nested: *mut ThreadScheduler,
            initial: (u32, u32, u32),
            vtable: u32,
            attached: (u32, u32, u32),
            resumed: (u32, u32, u32),
        }
        unsafe fn sample() -> (u32, u32, u32) {
            (
                current_scheduler_id(),
                context_schedule_group_id(),
                context_virtual_processor_id(),
            )
        }
        unsafe extern "win64" fn nested(arg: *mut Observation) {
            let ctx = context_current_context();
            (*arg).initial = sample();
            (*arg).vtable = ((*(*ctx).vtbl).get_vproc_id)(ctx);
            scheduler_attach((*arg).nested);
            (*arg).attached = sample();
            current_scheduler_detach();
            (*arg).resumed = sample();
            // A forgotten explicit attachment must not pollute the pool.
            scheduler_attach((*arg).nested);
        }
        unsafe {
            let original = current_scheduler_get();
            let before = sample();
            let target = scheduler_create(std::ptr::null());
            let group = new_group(target).cast::<Group>();
            let nested_scheduler = scheduler_create(std::ptr::null());
            let mut obs = Observation {
                nested: nested_scheduler,
                initial: (0, 0, 0),
                vtable: 0,
                attached: (0, 0, 0),
                resumed: (0, 0, 0),
            };
            let proc = nested as *const () as usize;
            crate::register_native_va(proc as u64, proc);
            scheduler_reference(target);
            group_reference(group);
            run_scheduled_task(ScheduledTaskPayload {
                proc_va: proc,
                data: std::ptr::addr_of_mut!(obs) as usize,
                sched: target as usize,
                group: group as usize,
            });
            assert_eq!(obs.initial.0, scheduler_id(target));
            assert_eq!(obs.initial.1, group_id(group));
            assert_ne!(obs.initial.2, u32::MAX);
            assert_eq!(obs.initial.2, obs.vtable);
            assert!((&*target).virtual_processors.contains(&obs.initial.2));
            assert!(!(&*nested_scheduler)
                .virtual_processors
                .contains(&obs.initial.2));
            assert_eq!(
                obs.attached,
                (scheduler_id(nested_scheduler), u32::MAX, u32::MAX)
            );
            assert_eq!(obs.resumed, obs.initial);
            assert_eq!(sample(), before);
            assert_eq!(before, (scheduler_id(original), u32::MAX, u32::MAX));
            assert_eq!(group_release(group), 0);
            assert_eq!(scheduler_release(target), 0);
            assert_eq!(scheduler_release(nested_scheduler), 0);
        }
    }

    #[test]
    fn details_scheduler_borrows_the_guest_virtual_interface() {
        use super::super::{
            details_scheduler_ctor, details_scheduler_ctor_sched, details_scheduler_get,
            details_scheduler_reference, details_scheduler_release, DetailsScheduler,
        };

        unsafe extern "win64" fn increment(this: *mut u8) -> u32 {
            let slot = this.add(8).cast::<u32>();
            let next = slot.read_unaligned() + 1;
            slot.write_unaligned(next);
            next
        }
        unsafe extern "win64" fn decrement(this: *mut u8) -> u32 {
            let slot = this.add(8).cast::<u32>();
            let next = slot.read_unaligned() - 1;
            slot.write_unaligned(next);
            next
        }
        let _: unsafe extern "win64" fn(*mut DetailsScheduler) = details_scheduler_ctor;
        unsafe {
            let mut table = [0u8; 50];
            let slots = table.as_mut_ptr().add(1).cast::<usize>();
            slots
                .add(4)
                .write_unaligned(increment as *const () as usize);
            slots
                .add(5)
                .write_unaligned(decrement as *const () as usize);
            let mut guest = [0x5au8; 14];
            let object = guest.as_mut_ptr().add(1);
            object.cast::<*mut usize>().write_unaligned(slots);
            object.add(8).cast::<u32>().write_unaligned(99);
            let mut storage = [0xa5u8; 10];
            let wrapper = storage.as_mut_ptr().add(1).cast::<DetailsScheduler>();
            details_scheduler_ctor(wrapper);
            assert!(details_scheduler_get(wrapper).is_null());
            assert_eq!(details_scheduler_reference(wrapper), 0);
            assert_eq!(details_scheduler_release(wrapper), 0);
            assert_eq!(
                details_scheduler_ctor_sched(wrapper, object.cast()),
                wrapper
            );
            assert_eq!(details_scheduler_get(wrapper), object.cast());
            assert_eq!(details_scheduler_reference(wrapper), 100);
            assert_eq!(details_scheduler_release(wrapper), 99);
            assert_eq!((guest[0], guest[13]), (0x5a, 0x5a));
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn vc10_view_tracks_shared_reference_count_and_attachment() {
        unsafe {
            let original = current_scheduler_get_vc100();
            assert!(!original.is_null());
            assert_eq!(current_scheduler_get_vc100(), original);
            let v = scheduler_create_vc100(std::ptr::null());
            let actual = owner(v.cast());
            assert_ne!(v, original);
            assert_eq!(view(actual), v);
            let get_id = slot!(v, 1, unsafe extern "win64" fn(*mut c_void) -> u32);
            let cpus = slot!(v, 2, unsafe extern "win64" fn(*mut c_void) -> u32);
            let policy = slot!(
                v,
                3,
                unsafe extern "win64" fn(*mut c_void, *mut SchedulerPolicy) -> *mut SchedulerPolicy
            );
            let inc = slot!(v, 4, unsafe extern "win64" fn(*mut c_void) -> u32);
            let dec = slot!(v, 5, unsafe extern "win64" fn(*mut c_void) -> u32);
            let enter = slot!(v, 7, unsafe extern "win64" fn(*mut c_void));
            assert_eq!(get_id(v), scheduler_id(actual));
            assert_eq!(cpus(v), scheduler_get_num_vprocs(actual));
            let mut bytes = [0xa5u8; 10];
            let dest = bytes.as_mut_ptr().add(1).cast::<SchedulerPolicy>();
            assert_eq!(policy(v, dest), dest);
            scheduler_policy_dtor(dest);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            assert_eq!(inc(v), 2);
            assert_eq!(scheduler_release(actual), 1);
            enter(v);
            assert_eq!(current_scheduler_get_vc100(), v);
            assert_eq!(task_scheduler(), actual as usize);
            assert_ne!(task_context(), 0);
            assert_eq!(current_scheduler_get(), actual);
            current_scheduler_detach();
            assert_eq!(current_scheduler_get_vc100(), original);
            assert_eq!(dec(v), 0);
        }
    }

    #[test]
    fn vc10_slots_8_and_9_schedule_group_and_direct_callbacks() {
        unsafe {
            let v = scheduler_create_vc100(std::ptr::null());
            let create = slot!(v, 8, unsafe extern "win64" fn(*mut c_void) -> *mut c_void);
            let direct = slot!(
                v,
                9,
                unsafe extern "win64" fn(*mut c_void, usize, *mut c_void)
            );
            let group = create(v);
            assert!(!group.is_null());
            let grouped = slot!(
                group,
                0,
                unsafe extern "win64" fn(*mut c_void, usize, *mut c_void)
            );
            let id = slot!(group, 1, unsafe extern "win64" fn(*mut c_void) -> u32);
            let inc = slot!(group, 2, unsafe extern "win64" fn(*mut c_void) -> u32);
            let dec = slot!(group, 3, unsafe extern "win64" fn(*mut c_void) -> u32);
            let second = create(v);
            let expected = id(group);
            assert_ne!(expected, u32::MAX);
            assert_ne!(expected, id(second));
            assert_eq!(dec(second), 0);
            assert_eq!(inc(group), 2);
            assert_eq!(dec(group), 1);
            let proc = callback as *const () as usize;
            crate::register_native_va(proc as u64, proc);
            for (submit, obj, expected_group) in [(grouped, group, expected), (direct, v, u32::MAX)]
            {
                let (sent, receive) = channel();
                let (release, wait) = channel();
                let state = Box::into_raw(Box::new(Probe { sent, wait }));
                submit(obj, proc, state.cast());
                let ids = receive.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(ids, (scheduler_id(owner(v.cast())), expected_group));
                if obj == group {
                    // The worker still holds the implicit group reference.
                    assert_eq!(dec(group), 1);
                }
                release.send(()).unwrap();
            }
            assert_eq!(context_schedule_group_id(), u32::MAX);
            release(v.cast());
            assert!(new_group(null_mut()).is_null());
            assert!(!enqueue_task(null_mut(), proc, null_mut(), null_mut()));
        }
    }
}
