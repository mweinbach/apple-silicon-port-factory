// Adapted from Wine 12.0-rc2 dlls/{concrt140,msvcp90}/details.c,
// Copyright 2010 Piotr Caban for CodeWeavers (LGPL-2.1-or-later).
// See also dlls/msvcp120/tests/msvcp120.c test_queue_base_v4. The v4
// interface uses eight stripes, even for one-byte elements. A stalled copy
// cannot prevent the other seven stripes from making progress.

use super::super::msvcp140::rtti;
use super::super::vcruntime140::_purecall;
use crate::Ptr;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Condvar, Mutex};

const STRIPES: usize = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc) struct Queue {
    vtable: *const usize,
    data: *mut QueueData,
    alloc_count: usize,
    item_size: usize,
}
const _: () = assert!(size_of::<Queue>() == 32);

// The template's guest allocator returns a page followed by typed storage.
// Object moves, copies and destruction must always use the guest's callbacks.
#[repr(C)]
struct Page {
    next: usize,
    mask: usize,
}
const _: () = assert!(size_of::<Page>() == 16);

#[derive(Default)]
struct Stripe {
    pages: VecDeque<usize>,
    read_ticket: usize,
    write_ticket: usize,
}

#[derive(Default)]
struct State {
    head: usize,
    tail: usize,
    stripes: [Stripe; STRIPES],
}

// Only this opaque field of Queue points into a Rust-owned allocation. The
// constructor creates it, swap transfers it and the base destructor owns it.
// The MSVC queue representation starts on a guest NFS cache line.
#[repr(align(64))]
#[derive(Default)]
struct QueueData {
    legacy_vtable: bool,
    state: Mutex<State>,
    changed: Condvar,
}

static BASE_VTABLE: rtti::Table<6, 1> = rtti::Table::new(
    &raw const BASE_VTABLE,
    [b".?AV_Concurrent_queue_base_v4@details@Concurrency@@"],
    [
        Ptr(_purecall as *const ()), // Move item
        Ptr(_purecall as *const ()), // Copy item
        Ptr(_purecall as *const ()), // Assign and destroy
        Ptr(deleting_dtor as *const ()),
        Ptr(_purecall as *const ()), // Allocate page
        Ptr(_purecall as *const ()), // Deallocate page
    ],
);

// The VC10 ABI has no Move_item slot. VC11, VC12 and ConcRT140 use the
// six-slot version above. See _MSVCP_VER == 100 in msvcp90/details.c.
static BASE_VTABLE_100: rtti::Table<5, 1> = rtti::Table::new(
    &raw const BASE_VTABLE_100,
    [b".?AV_Concurrent_queue_base_v4@details@Concurrency@@"],
    [
        Ptr(_purecall as *const ()),
        Ptr(_purecall as *const ()),
        Ptr(deleting_dtor as *const ()),
        Ptr(_purecall as *const ()),
        Ptr(_purecall as *const ()),
    ],
);

impl Queue {
    unsafe fn method(&self, slot: usize) -> usize {
        if self.vtable.is_null() {
            _purecall();
        }
        let legacy = self.data.as_ref().is_some_and(|data| data.legacy_vtable);
        let Some(index) = slot.checked_sub(usize::from(legacy)) else {
            _purecall();
        };
        let callback = self.vtable.add(index).read_unaligned();
        if callback == 0 {
            _purecall();
        }
        callback
    }
}

pub(in crate::misc) unsafe extern "win64" fn ctor(
    this: *mut Queue,
    item_size: usize,
) -> *mut Queue {
    construct(this, item_size, false)
}

pub(in crate::misc) unsafe extern "win64" fn ctor_100(
    this: *mut Queue,
    item_size: usize,
) -> *mut Queue {
    construct(this, item_size, true)
}

unsafe fn construct(this: *mut Queue, item_size: usize, legacy_vtable: bool) -> *mut Queue {
    if this.is_null() {
        return this;
    }
    let slots: &[Ptr] = if legacy_vtable {
        &BASE_VTABLE_100.slots
    } else {
        &BASE_VTABLE.slots
    };
    crate::com::register_static_ptr_slice(slots);
    let alloc_count = match item_size {
        0..=8 => 32,
        9..=16 => 16,
        17..=32 => 8,
        33..=64 => 4,
        65..=128 => 2,
        _ => 1,
    };
    this.write_unaligned(Queue {
        vtable: slots.as_ptr().cast(),
        data: Box::into_raw(Box::new(QueueData {
            legacy_vtable,
            ..QueueData::default()
        })),
        alloc_count,
        item_size,
    });
    this
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut Queue) {
    if this.is_null() {
        return;
    }
    let data = ptr::addr_of_mut!((*this).data);
    let owned = data.read_unaligned();
    if !owned.is_null() {
        data.write_unaligned(ptr::null_mut());
        // The derived class calls finish_clear before entering the base dtor.
        drop(Box::from_raw(owned));
    }
}

unsafe extern "win64" fn deleting_dtor(this: *mut Queue, flags: u32) -> *mut Queue {
    rtti::deleting_dtor(this, flags, |queue| dtor(queue))
}

pub(in crate::misc) unsafe extern "win64" fn size(this: *const Queue) -> usize {
    if this.is_null() {
        return 0;
    }
    let Some(data) = this.read_unaligned().data.as_ref() else {
        return 0;
    };
    let state = data.state.lock().unwrap_or_else(|e| e.into_inner());
    state.tail.wrapping_sub(state.head)
}

pub(in crate::misc) unsafe extern "win64" fn empty(this: *const Queue) -> u8 {
    u8::from(size(this) == 0)
}

pub(in crate::misc) unsafe extern "win64" fn swap(this: *mut Queue, other: *mut Queue) {
    if this.is_null() || other.is_null() || this == other {
        return;
    }
    let left = this.read_unaligned();
    let right = other.read_unaligned();
    if left.item_size != right.item_size || left.alloc_count != right.alloc_count {
        super::throw_concrt_error("concurrent_queue: incompatible element types in swap");
        return;
    }
    // Swapping two queues does not exchange their derived vtables.
    ptr::addr_of_mut!((*this).data).write_unaligned(right.data);
    ptr::addr_of_mut!((*other).data).write_unaligned(left.data);
}

// Stripe ticket numbers wrap when the global position wraps.
fn next_ticket(ticket: usize) -> usize {
    (ticket + 1) & (usize::MAX / STRIPES)
}

// _Xmem in Wine's details.c resolves to msvcp140!_Xbad_alloc.
pub(in crate::misc) unsafe extern "win64" fn throw_exception(_this: *const Queue) {
    crate::ucrt::cxx::throw_bad_alloc();
}

enum PushError {
    InvalidArgument,
    Allocation,
}

impl PushError {
    unsafe fn raise(self) {
        match self {
            Self::Allocation => crate::ucrt::cxx::throw_bad_alloc(),
            Self::InvalidArgument => {
                super::throw_concrt_error("concurrent_queue: invalid push argument")
            }
        }
    }
}

unsafe fn push_item(this: *mut Queue, src: *const c_void, slot: usize) -> Result<(), PushError> {
    if this.is_null() || src.is_null() {
        return Err(PushError::InvalidArgument);
    }
    let queue = this.read_unaligned();
    let Some(data) = queue.data.as_ref() else {
        return Err(PushError::InvalidArgument);
    };
    let construct = queue.method(slot);
    let (stripe, ticket, index, mut page) = {
        let mut state = data.state.lock().unwrap_or_else(|e| e.into_inner());
        let pos = state.tail;
        state.tail = pos.wrapping_add(1);
        let stripe = pos % STRIPES;
        let ticket = pos / STRIPES;
        while state.stripes[stripe].write_ticket != ticket {
            state = data.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        let index = ticket & (queue.alloc_count - 1);
        let page = if index == 0 {
            0
        } else {
            state.stripes[stripe].pages.back().copied().unwrap_or(0)
        };
        (stripe, ticket, index, page)
    };

    // No internal lock crosses a guest call. The reservation protects this
    // slot until write_ticket is advanced, including during guest allocation.
    let new_page = page == 0;
    if new_page {
        page = crate::call_guest8(queue.method(4), this as u64, 0, 0, 0, 0, 0, 0, 0) as usize;
        if page != 0 {
            (page as *mut Page).write_unaligned(Page { next: 0, mask: 0 });
        }
    }
    if page != 0 {
        crate::call_guest8(
            construct,
            this as u64,
            page as u64,
            index as u64,
            src as u64,
            0,
            0,
            0,
            0,
        );
    }
    {
        let mut state = data.state.lock().unwrap_or_else(|e| e.into_inner());
        let lane = &mut state.stripes[stripe];
        if index == 0 {
            lane.pages.push_back(page);
        } else if let Some(tail) = lane.pages.back_mut() {
            *tail = page;
        }
        if page != 0 {
            let count = lane.pages.len();
            if new_page && count > 1 {
                let previous = lane.pages[count - 2] as *mut Page;
                if !previous.is_null() {
                    ptr::addr_of_mut!((*previous).next).write_unaligned(page);
                }
            }
            let mask = ptr::addr_of_mut!((*(page as *mut Page)).mask);
            mask.write_unaligned(mask.read_unaligned() | (1usize << index));
        }
        lane.write_ticket = next_ticket(ticket);
    }
    data.changed.notify_all();
    if page == 0 {
        // Publish an empty slot before raising, so the next writer and pop
        // can make progress even after an allocator returns null.
        return Err(PushError::Allocation);
    }
    Ok(())
}

pub(in crate::misc) unsafe extern "win64" fn push(this: *mut Queue, src: *const c_void) {
    if let Err(error) = push_item(this, src, 1) {
        error.raise();
    }
}

pub(in crate::misc) unsafe extern "win64" fn move_push(this: *mut Queue, src: *mut c_void) {
    if let Err(error) = push_item(this, src, 0) {
        error.raise();
    }
}

pub(in crate::misc) unsafe extern "win64" fn pop_if_present(
    this: *mut Queue,
    dst: *mut c_void,
) -> u8 {
    if this.is_null() || dst.is_null() {
        return 0;
    }
    let queue = this.read_unaligned();
    let Some(data) = queue.data.as_ref() else {
        return 0;
    };
    loop {
        let (stripe, ticket, page, index, present) = {
            let mut state = data.state.lock().unwrap_or_else(|e| e.into_inner());
            let pos = state.head;
            if pos == state.tail {
                return 0;
            }
            state.head = pos.wrapping_add(1);
            let stripe = pos % STRIPES;
            let ticket = pos / STRIPES;
            while state.stripes[stripe].read_ticket != ticket
                || state.stripes[stripe].write_ticket == ticket
            {
                state = data.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            let page = state.stripes[stripe].pages.front().copied().unwrap_or(0) as *mut Page;
            let index = ticket & (queue.alloc_count - 1);
            let present = !page.is_null()
                && ptr::addr_of!((*page).mask).read_unaligned() & (1usize << index) != 0;
            (stripe, ticket, page, index, present)
        };
        if present {
            crate::call_guest8(
                queue.method(2),
                this as u64,
                dst as u64,
                page as u64,
                index as u64,
                0,
                0,
                0,
                0,
            );
        }
        let exhausted = index + 1 == queue.alloc_count;
        {
            let mut state = data.state.lock().unwrap_or_else(|e| e.into_inner());
            let lane = &mut state.stripes[stripe];
            if exhausted {
                lane.pages.pop_front();
            }
            lane.read_ticket = next_ticket(ticket);
        }
        data.changed.notify_all();
        if exhausted && !page.is_null() {
            crate::call_guest8(queue.method(5), this as u64, page as u64, 0, 0, 0, 0, 0, 0);
        }
        if present {
            return 1;
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn finish_clear(this: *mut Queue) {
    if this.is_null() {
        return;
    }
    let queue = this.read_unaligned();
    let Some(data) = queue.data.as_ref() else {
        return;
    };
    // The caller already destroyed the elements. Release the remaining
    // partial pages through the derived allocator, outside the state lock.
    let prior = std::mem::take(&mut *data.state.lock().unwrap_or_else(|e| e.into_inner()));
    for stripe in prior.stripes {
        for page in stripe.pages {
            if page != 0 {
                crate::call_guest8(queue.method(5), this as u64, page as u64, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

// MSVC 14.16 include/concurrent_queue.h, _Concurrent_queue_iterator_base_v4.
// These unsafe iterators borrow the queue's actual elements. The queue must
// outlive them and cannot be modified while iterating. Guest comparison and
// dereference use only the second pointer, with null representing end.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc) struct QueueIterator {
    rep: *mut Cursor,
    item: *mut u8,
}

const _: () = assert!(size_of::<QueueIterator>() == 16);

impl QueueIterator {
    const END: Self = Self {
        rep: ptr::null_mut(),
        item: ptr::null_mut(),
    };
}

#[derive(Clone, Copy)]
struct Cursor {
    queue: Queue,
    next: usize,
    tail: usize,
}

impl Cursor {
    unsafe fn next_item(&mut self) -> *mut u8 {
        let queue = self.queue;
        let Some(data) = queue.data.as_ref() else {
            return ptr::null_mut();
        };
        let state = data.state.lock().unwrap_or_else(|e| e.into_inner());
        while self.next != self.tail {
            let pos = self.next;
            self.next = pos.wrapping_add(1);
            let lane = &state.stripes[pos % STRIPES];
            let ticket = pos / STRIPES;
            // The first retained page can already be partially consumed.
            // Compute the relative page using the stripe's local ticket,
            // taking wraparound of the global size_t counter into account.
            let distance = ticket.wrapping_sub(lane.read_ticket) & (usize::MAX / STRIPES);
            let offset = (lane.read_ticket % queue.alloc_count) + distance;
            let Some(&page) = lane.pages.get(offset / queue.alloc_count) else {
                continue;
            };
            let index = offset % queue.alloc_count;
            if page == 0
                || ptr::addr_of!((*(page as *const Page)).mask).read_unaligned() & (1usize << index)
                    == 0
            {
                // Skip tickets whose allocation or element construction failed.
                continue;
            }
            let Some(bytes) = index.checked_mul(queue.item_size) else {
                return ptr::null_mut();
            };
            return (page as *mut Page).add(1).cast::<u8>().add(bytes);
        }
        ptr::null_mut()
    }
}

pub(in crate::misc) unsafe extern "win64" fn iterator_ctor(
    this: *mut QueueIterator,
    source: *const Queue,
) -> *mut QueueIterator {
    if this.is_null() {
        return this;
    }
    this.write_unaligned(QueueIterator::END);
    if source.is_null() {
        return this;
    }
    let queue = source.read_unaligned();
    let Some(data) = queue.data.as_ref() else {
        return this;
    };
    let mut cursor = {
        let state = data.state.lock().unwrap_or_else(|e| e.into_inner());
        Cursor {
            queue,
            next: state.head,
            tail: state.tail,
        }
    };
    let item = cursor.next_item();
    if !item.is_null() {
        this.write_unaligned(QueueIterator {
            rep: Box::into_raw(Box::new(cursor)),
            item,
        });
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn iterator_dtor(this: *mut QueueIterator) {
    if !this.is_null() {
        let iter = this.read_unaligned();
        this.write_unaligned(QueueIterator::END);
        if !iter.rep.is_null() {
            drop(Box::from_raw(iter.rep));
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn iterator_assign(
    this: *mut QueueIterator,
    source: *const QueueIterator,
) {
    if this.is_null() || source.is_null() || ptr::eq(this, source) {
        return;
    }
    let mut copy = source.read_unaligned();
    if !copy.rep.is_null() {
        copy.rep = Box::into_raw(Box::new(*copy.rep));
    }
    iterator_dtor(this);
    this.write_unaligned(copy);
}

pub(in crate::misc) unsafe extern "win64" fn iterator_advance(this: *mut QueueIterator) {
    if this.is_null() {
        return;
    }
    let mut iter = this.read_unaligned();
    if let Some(cursor) = iter.rep.as_mut() {
        iter.item = cursor.next_item();
        if iter.item.is_null() {
            iterator_dtor(this);
        } else {
            this.write_unaligned(iter);
        }
    }
}

#[cfg(test)]
mod tests {
    // v4 ABI test cases in Wine 12.0-rc2 dlls/msvcp120/tests/msvcp120.c,
    // Copyright 2014 Yifu Wang for ESRI (LGPL-2.1-or-later).
    use super::*;

    #[test]
    fn queue_abi_and_exports() {
        macro_rules! check {
            ($name:literal, $function:ident, $ty:ty) => {{
                let handler: $ty = $function;
                for dll in ["msvcp110.dll", "msvcp120.dll", "concrt140.dll"] {
                    assert_eq!(
                        crate::lookup(dll, $name),
                        Some(handler as *const ()),
                        "{dll}"
                    );
                }
                let vc10 = match stringify!($function) {
                    "ctor" => Some(ctor_100 as *const ()),
                    "move_push" | "swap" => None,
                    _ => Some(handler as *const ()),
                };
                assert_eq!(crate::lookup("msvcp100.dll", $name), vc10);
            }};
        }
        check!("??0_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@AEBV_Concurrent_queue_base_v4@12@@Z",iterator_ctor, unsafe extern "win64" fn(*mut QueueIterator,*const Queue)->*mut QueueIterator);
        check!(
            "??1_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@XZ",
            iterator_dtor,
            unsafe extern "win64" fn(*mut QueueIterator)
        );
        check!(
            "?_Assign@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXAEBV123@@Z",
            iterator_assign,
            unsafe extern "win64" fn(*mut QueueIterator, *const QueueIterator)
        );
        check!(
            "?_Advance@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXXZ",
            iterator_advance,
            unsafe extern "win64" fn(*mut QueueIterator)
        );
        check!(
            "?_Internal_throw_exception@_Concurrent_queue_base_v4@details@Concurrency@@IEBAXXZ",
            throw_exception,
            unsafe extern "win64" fn(*const Queue)
        );
        check!(
            "??0_Concurrent_queue_base_v4@details@Concurrency@@IEAA@_K@Z",
            ctor,
            unsafe extern "win64" fn(*mut Queue, usize) -> *mut Queue
        );
        check!(
            "??1_Concurrent_queue_base_v4@details@Concurrency@@MEAA@XZ",
            dtor,
            unsafe extern "win64" fn(*mut Queue)
        );
        check!(
            "?_Internal_empty@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_NXZ",
            empty,
            unsafe extern "win64" fn(*const Queue) -> u8
        );
        check!(
            "?_Internal_size@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_KXZ",
            size,
            unsafe extern "win64" fn(*const Queue) -> usize
        );
        check!(
            "?_Internal_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEBX@Z",
            push,
            unsafe extern "win64" fn(*mut Queue, *const c_void)
        );
        check!(
            "?_Internal_move_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEAX@Z",
            move_push,
            unsafe extern "win64" fn(*mut Queue, *mut c_void)
        );
        check!(
            "?_Internal_pop_if_present@_Concurrent_queue_base_v4@details@Concurrency@@IEAA_NPEAX@Z",
            pop_if_present,
            unsafe extern "win64" fn(*mut Queue, *mut c_void) -> u8
        );
        check!(
            "?_Internal_finish_clear@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXXZ",
            finish_clear,
            unsafe extern "win64" fn(*mut Queue)
        );
        check!(
            "?_Internal_swap@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXAEAV123@@Z",
            swap,
            unsafe extern "win64" fn(*mut Queue, *mut Queue)
        );
    }

    type TestPage = [u8; 1 + 16 + 32 * size_of::<u64>()];

    unsafe extern "win64" fn allocate(_q: *const Queue) -> *mut Page {
        Box::into_raw(Box::new([0u8; size_of::<TestPage>()]))
            .cast::<u8>()
            .add(1)
            .cast()
    }

    unsafe extern "win64" fn reject(_q: *const Queue) -> *mut Page {
        ptr::null_mut()
    }

    unsafe extern "win64" fn release(_q: *const Queue, page: *mut Page) {
        drop(Box::from_raw(page.cast::<u8>().sub(1).cast::<TestPage>()));
    }

    unsafe fn item(page: *mut Page, idx: usize) -> *mut u64 {
        page.add(1).cast::<u64>().add(idx)
    }

    unsafe extern "win64" fn copy_elem(
        q: *const Queue,
        page: *mut Page,
        index: usize,
        src: *const u64,
    ) {
        let _ = size(q); // Re-entry must not deadlock on the queue lock.
        item(page, index).write_unaligned(src.read_unaligned());
    }
    unsafe extern "win64" fn move_elem(
        q: *const Queue,
        page: *mut Page,
        index: usize,
        src: *mut u64,
    ) {
        copy_elem(q, page, index, src);
        src.write_unaligned(0);
    }
    unsafe extern "win64" fn take_elem(
        _q: *const Queue,
        out: *mut u64,
        page: *mut Page,
        index: usize,
    ) {
        out.write_unaligned(item(page, index).read_unaligned());
        item(page, index).write_unaligned(u64::MAX);
    }

    fn test_vtable() -> [usize; 6] {
        [
            move_elem as *const () as usize,
            copy_elem as *const () as usize,
            take_elem as *const () as usize,
            0,
            allocate as *const () as usize,
            release as *const () as usize,
        ]
    }

    #[test]
    fn vc10_five_slot_queue_dispatches_copy_take_and_allocator() {
        unsafe {
            let mut bytes = [0u8; 33];
            let ctor: unsafe extern "win64" fn(*mut Queue, usize) -> *mut Queue = ctor_100;
            let q = ctor(bytes.as_mut_ptr().add(1).cast(), 8);
            let base = q.read_unaligned().vtable;
            assert_eq!(
                base.add(2).read_unaligned(),
                deleting_dtor as *const () as usize
            );
            let modern = test_vtable();
            let legacy = [modern[1], modern[2], 0, modern[4], modern[5]];
            ptr::addr_of_mut!((*q).vtable).write_unaligned(legacy.as_ptr());
            for i in 0..257u64 {
                push(q, ptr::addr_of!(i).cast());
            }
            let mut out = u64::MAX;
            for i in 0..257 {
                assert_eq!(pop_if_present(q, ptr::addr_of_mut!(out).cast()), 1);
                assert_eq!(out, i);
            }
            assert_eq!(empty(q), 1);
            finish_clear(q);
            dtor(q);
        }
    }

    #[test]
    fn unaligned_queue_callbacks_cross_page_boundaries_and_swap() {
        unsafe {
            let mut bytes = [0xcdu8; 34];
            let mut other = [0u8; 33];
            let q = bytes.as_mut_ptr().add(1).cast::<Queue>();
            for (size, count) in [
                (0, 32),
                (8, 32),
                (9, 16),
                (32, 8),
                (64, 4),
                (128, 2),
                (129, 1),
            ] {
                assert_eq!(ctor(q, size), q);
                let value = q.read_unaligned();
                assert_eq!((value.alloc_count, value.item_size), (count, size));
                assert_eq!(value.data as usize % 64, 0);
                assert_eq!(empty(q), 1);
                assert_eq!(
                    super::super::super::vcruntime140::__RTtypeid(q.cast()),
                    BASE_VTABLE.descriptor(0)
                );
                dtor(q);
            }

            let vtable = test_vtable();
            let q2 = ctor(other.as_mut_ptr().add(1).cast(), 8);
            ctor(q, 8);
            ptr::addr_of_mut!((*q).vtable).write_unaligned(vtable.as_ptr());
            ptr::addr_of_mut!((*q2).vtable).write_unaligned(vtable.as_ptr());
            let mut value = [0u8; 9];
            let p = value.as_mut_ptr().add(1).cast::<u64>();
            for i in 1..=257u64 {
                p.write_unaligned(i);
                if i % 2 == 1 {
                    move_push(q, p.cast());
                    assert_eq!(p.read_unaligned(), 0);
                } else {
                    push(q, p.cast());
                    assert_eq!(p.read_unaligned(), i);
                }
                assert_eq!(size(q), i as usize);
            }
            {
                let data = q.read_unaligned().data;
                let state = (*data).state.lock().unwrap();
                let pages = &state.stripes[0].pages;
                assert_eq!(pages.len(), 2);
                let header = (pages[0] as *const Page).read_unaligned();
                assert_eq!((header.next, header.mask), (pages[1], u32::MAX as usize));
                assert_eq!((pages[1] as *const Page).read_unaligned().mask, 1);
            }
            swap(q, q2);
            assert_eq!(empty(q), 1);
            assert_eq!(pop_if_present(q2, ptr::null_mut()), 0);
            for i in 1..=257 {
                assert_eq!(pop_if_present(q2, p.cast()), 1);
                assert_eq!(p.read_unaligned(), i);
            }
            assert_eq!(pop_if_present(q2, p.cast()), 0);
            assert_eq!(p.read_unaligned(), 257);
            finish_clear(q2);
            finish_clear(q2);
            dtor(q2);
            dtor(q);
            assert_eq!((bytes[0], bytes[33]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn queue_failed_allocation_does_not_wedge_a_stripe() {
        unsafe {
            let mut bytes = [0u8; 33];
            let q = ctor(bytes.as_mut_ptr().add(1).cast(), 8);
            let mut failed = test_vtable();
            failed[4] = reject as *const () as usize;
            ptr::addr_of_mut!((*q).vtable).write_unaligned(failed.as_ptr());
            let mut value = 1u64;
            let p = ptr::addr_of_mut!(value).cast();
            assert!(matches!(push_item(q, p, 1), Err(PushError::Allocation)));
            let vtable = test_vtable();
            ptr::addr_of_mut!((*q).vtable).write_unaligned(vtable.as_ptr());
            for i in 2..=9 {
                value = i;
                push(q, p);
            }
            let mut iter = QueueIterator::END;
            iterator_ctor(&mut iter, q);
            assert_eq!(iter.item.cast::<u64>().read_unaligned(), 2);
            iterator_dtor(&mut iter);
            for i in 2..=9 {
                assert_eq!(pop_if_present(q, p), 1);
                assert_eq!(value, i);
            }
            assert_eq!(empty(q), 1);
            finish_clear(q);
            dtor(q);
        }
    }

    #[test]
    fn parallel_push_and_pop_return_every_value_once() {
        unsafe {
            let mut bytes = [0u8; 33];
            let q = ctor(bytes.as_mut_ptr().add(1).cast(), 8);
            let vtable = test_vtable();
            ptr::addr_of_mut!((*q).vtable).write_unaligned(vtable.as_ptr());
            let address = q as usize;
            std::thread::scope(|s| {
                for worker in 0..4u64 {
                    s.spawn(move || {
                        for i in 0..256u64 {
                            let value = worker * 256 + i;
                            push(address as *mut Queue, ptr::addr_of!(value).cast());
                        }
                    });
                }
            });
            assert_eq!(size(q), 1024);
            let mut items = std::thread::scope(|s| {
                let mut workers = Vec::new();
                for _ in 0..4 {
                    workers.push(s.spawn(move || {
                        let mut values = Vec::new();
                        let mut value = 0u64;
                        while pop_if_present(address as *mut Queue, ptr::addr_of_mut!(value).cast())
                            != 0
                        {
                            values.push(value);
                        }
                        values
                    }));
                }
                workers
                    .into_iter()
                    .flat_map(|w| w.join().unwrap())
                    .collect::<Vec<_>>()
            });
            items.sort_unstable();
            assert_eq!(items, (0..1024).collect::<Vec<_>>());
            assert_eq!(empty(q), 1);
            finish_clear(q);
            dtor(q);
        }
    }

    #[test]
    fn independent_iterators_cross_partial_pages_and_borrow_guest_items() {
        unsafe {
            let mut storage = [0u8; 33];
            let q = ctor(storage.as_mut_ptr().add(1).cast(), 8);
            let mut bytes = [0xabu8; 18];
            let it = bytes.as_mut_ptr().add(1).cast::<QueueIterator>();
            assert_eq!(iterator_ctor(it, q), it);
            assert!(it.read_unaligned().item.is_null());
            iterator_dtor(it);
            let methods = test_vtable();
            ptr::addr_of_mut!((*q).vtable).write_unaligned(methods.as_ptr());
            for i in 0..601u64 {
                push(q, ptr::addr_of!(i).cast());
            }
            let mut out = 0u64;
            for i in 0..13 {
                assert_eq!(pop_if_present(q, ptr::addr_of_mut!(out).cast()), 1);
                assert_eq!(out, i);
            }

            iterator_ctor(it, q);
            let mut copy = QueueIterator::END;
            iterator_assign(&mut copy, it);
            iterator_assign(it, it);
            assert_ne!(copy.rep, it.read_unaligned().rep);
            assert_eq!(copy.item, it.read_unaligned().item);
            assert_eq!(copy.item.cast::<u64>().read_unaligned(), 13);
            copy.item.cast::<u64>().write_unaligned(13_000);
            for expected in 13..601 {
                let item = it.read_unaligned().item;
                assert!(!item.is_null());
                assert_eq!(
                    item.cast::<u64>().read_unaligned(),
                    if expected == 13 { 13_000 } else { expected }
                );
                iterator_advance(it);
            }
            assert!(it.read_unaligned().rep.is_null());
            assert!(it.read_unaligned().item.is_null());
            assert_eq!(copy.item.cast::<u64>().read_unaligned(), 13_000);
            iterator_advance(&mut copy);
            assert_eq!(copy.item.cast::<u64>().read_unaligned(), 14);
            iterator_assign(&mut copy, it);
            assert!(copy.item.is_null());
            iterator_dtor(&mut copy);
            iterator_dtor(it);
            assert_eq!((bytes[0], bytes[17]), (0xab, 0xab));

            assert_eq!(pop_if_present(q, ptr::addr_of_mut!(out).cast()), 1);
            assert_eq!(out, 13_000);
            while pop_if_present(q, ptr::addr_of_mut!(out).cast()) != 0 {}
            finish_clear(q);
            dtor(q);
        }
    }
}
