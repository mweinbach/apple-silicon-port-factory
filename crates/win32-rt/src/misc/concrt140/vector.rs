// Adapted from Wine 12.0-rc2 dlls/{concrt140,msvcp90}/details.c,
// Copyright 2010 Piotr Caban for CodeWeavers (LGPL-2.1-or-later).
// The same x64 v4 ABI is exercised by dlls/msvcp120/tests/msvcp120.c
// test_vector_base_v4 and test_vector_base_v4__Segment_index_of.

use std::ffi::c_void;
use std::ptr;
use std::sync::{Condvar, Mutex};

const INLINE: usize = 3;
const SEGMENTS: usize = usize::BITS as usize;
const ALLOCATING: usize = 1;

// The template initializes segment to &storage[0]. It owns the elements and
// frees the blocks returned by clear/compact. Only an expanded segment table
// is owned by this base class.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc) struct Vector {
    allocator: usize,
    storage: [usize; INLINE],
    first_block: usize,
    early_size: usize,
    segment: *mut usize,
}

#[repr(C)]
struct CompactBlock {
    first_block: usize,
    blocks: [usize; SEGMENTS],
}

const _: () = assert!(size_of::<Vector>() == 56);
const _: () = assert!(size_of::<CompactBlock>() == 520);

#[derive(Debug, PartialEq, Eq)]
enum Error {
    Bounds,
    Table,
    Allocation,
    TableAllocation,
    Callback,
}

impl Error {
    unsafe fn raise(self) {
        use crate::ucrt::cxx::{throw_std_failure, StdFailure};
        match self {
            Self::Bounds => {
                throw_std_failure(StdFailure::OutOfRange, c"Index out of range".as_ptr())
            }
            Self::Table => throw_std_failure(
                StdFailure::OutOfRange,
                c"Index out of segments table range".as_ptr(),
            ),
            Self::Allocation => throw_std_failure(
                StdFailure::RangeError,
                c"Index is inside segment which failed to be allocated".as_ptr(),
            ),
            Self::TableAllocation => crate::ucrt::cxx::throw_bad_alloc(),
            Self::Callback => {
                super::throw_concrt_error("concurrent_vector: missing element callback")
            }
        }
    }
}

// The decoration uses size_t. Unknown codes, including values whose low
// 32 bits coincide with a known code, fall through without a throw.
pub(in crate::misc) unsafe extern "win64" fn throw_exception(_this: *const Vector, code: usize) {
    match code {
        0 => Error::Bounds.raise(),
        1 => Error::Table.raise(),
        2 => Error::Allocation.raise(),
        _ => {}
    }
}

// Guest objects can be unaligned, including the size and segment pointer.
// Serialize only their short metadata operations. The same gate protects the
// allocation marker and the size reservation for a particular vector.
struct Gate {
    lock: Mutex<()>,
    changed: Condvar,
}

fn gate(this: *const Vector) -> &'static Gate {
    static GATES: [Gate; 64] = [const {
        Gate {
            lock: Mutex::new(()),
            changed: Condvar::new(),
        }
    }; 64];
    &GATES[(this as usize >> 3) % GATES.len()]
}

pub(in crate::misc) unsafe extern "win64" fn segment_index(index: usize) -> usize {
    (index | 1).ilog2() as usize
}

fn block_count(len: usize) -> usize {
    if len == 0 {
        0
    } else {
        (len - 1 | 1).ilog2() as usize + 1
    }
}

fn block_start(block: usize) -> usize {
    (1usize << block) & !1
}

fn checked_blocks(len: usize, width: usize, max: usize) -> Result<usize, Error> {
    if width == 0 || len > max {
        return Err(Error::Bounds);
    }
    let required = block_count(len);
    let capacity = 1usize.checked_shl(required as u32).ok_or(Error::Table)?;
    if len != 0 && capacity > isize::MAX as usize / width {
        return Err(Error::Bounds);
    }
    Ok(required)
}

unsafe fn inline(this: *const Vector) -> *mut usize {
    ptr::addr_of!((*this).storage).cast_mut().cast()
}

impl Vector {
    unsafe fn allocated(&self, this: *const Vector) -> usize {
        if self.segment.is_null() {
            return 0;
        }
        let limit = if self.segment == inline(this) {
            INLINE
        } else {
            SEGMENTS
        };
        (0..limit)
            .find(|&i| self.segment.add(i).read_unaligned() <= ALLOCATING)
            .unwrap_or(limit)
    }

    unsafe fn address(&self, idx: usize, width: usize) -> Result<usize, Error> {
        let block = segment_index(idx);
        let entry = self.segment.add(block).read_unaligned();
        if entry <= ALLOCATING {
            return Err(Error::Allocation);
        }
        let offset = (idx - block_start(block))
            .checked_mul(width)
            .ok_or(Error::Bounds)?;
        entry.checked_add(offset).ok_or(Error::Bounds)
    }
}

pub(in crate::misc) unsafe extern "win64" fn capacity(this: *const Vector) -> usize {
    if this.is_null() {
        return 0;
    }
    let _guard = gate(this).lock.lock().unwrap_or_else(|e| e.into_inner());
    let blocks = this.read_unaligned().allocated(this);
    if blocks == 0 {
        0
    } else {
        1usize.checked_shl(blocks as u32).unwrap_or(usize::MAX)
    }
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut Vector) {
    if this.is_null() {
        return;
    }
    let table = ptr::addr_of_mut!((*this).segment);
    let owned = table.read_unaligned();
    if !owned.is_null() && owned != inline(this) {
        table.write_unaligned(inline(this));
        super::cache::free(owned.cast());
    }
}

unsafe fn reserve_inner(
    this: *mut Vector,
    len: usize,
    width: usize,
    max: usize,
) -> Result<(), Error> {
    let required = checked_blocks(len, width, max)?;
    if this.is_null() {
        return Err(Error::Table);
    }
    let g = gate(this);
    loop {
        let guard = g.lock.lock().unwrap_or_else(|e| e.into_inner());
        let v = this.read_unaligned();
        if v.segment.is_null() {
            return Err(Error::Table);
        }
        let index = v.allocated(this);
        if index >= required {
            return Ok(());
        }
        if index == INLINE && v.segment == inline(this) {
            // The expanded pointer table uses the guest cache-line allocator
            // independently of the element allocator. Report OOM after unlock.
            let table = super::cache::try_allocate(SEGMENTS, size_of::<usize>())
                .ok_or(Error::TableAllocation)?
                .cast::<usize>();
            table.write_bytes(0, SEGMENTS);
            table.cast::<[usize; INLINE]>().write_unaligned(v.storage);
            ptr::addr_of_mut!((*this).segment).write_unaligned(table);
            continue;
        }
        let entry = v.segment.add(index);
        if entry.read_unaligned() == ALLOCATING {
            drop(g.changed.wait(guard).unwrap_or_else(|e| e.into_inner()));
            continue;
        }
        if index != 0 && index < v.first_block {
            let offset = block_start(index).checked_mul(width).ok_or(Error::Bounds)?;
            let base = v.segment.read_unaligned();
            entry.write_unaligned(base.checked_add(offset).ok_or(Error::Bounds)?);
            continue;
        }
        if v.allocator == 0 {
            return Err(Error::Callback);
        }
        let power = if index == 0 {
            ptr::addr_of_mut!((*this).first_block).write_unaligned(required);
            required
        } else {
            index
        };
        entry.write_unaligned(ALLOCATING);
        drop(guard);
        let block =
            crate::call_guest8(v.allocator, this as u64, 1u64 << power, 0, 0, 0, 0, 0, 0) as usize;
        let _guard = g.lock.lock().unwrap_or_else(|e| e.into_inner());
        // Later slots (and a promotion out of inline storage) cannot be
        // published until the marker in this slot has been resolved.
        if block <= ALLOCATING {
            entry.write_unaligned(0);
            if index == 0 {
                ptr::addr_of_mut!((*this).first_block).write_unaligned(0);
            }
            g.changed.notify_all();
            return Err(Error::Allocation);
        }
        entry.write_unaligned(block);
        g.changed.notify_all();
    }
}

pub(in crate::misc) unsafe extern "win64" fn reserve(
    this: *mut Vector,
    count: usize,
    width: usize,
    max: usize,
) {
    if let Err(e) = reserve_inner(this, count, width, max) {
        e.raise();
    }
}

enum Growth {
    By(usize),
    AtLeast(usize),
}

// Publish early_size only once all storage exists. The old table stays valid
// during promotion because the inline entries are never freed or overwritten.
unsafe fn claim(this: *mut Vector, growth: Growth, width: usize) -> Result<(Vector, usize), Error> {
    if this.is_null() {
        return Err(Error::Table);
    }
    loop {
        let guard = gate(this).lock.lock().unwrap_or_else(|e| e.into_inner());
        let v = this.read_unaligned();
        let end = match growth {
            Growth::By(n) => v.early_size.checked_add(n).ok_or(Error::Bounds)?,
            Growth::AtLeast(n) => v.early_size.max(n),
        };
        if end == v.early_size {
            return Ok((v, end));
        }
        let needed = checked_blocks(end, width, usize::MAX)?;
        if v.allocated(this) >= needed {
            ptr::addr_of_mut!((*this).early_size).write_unaligned(end);
            return Ok((v, end));
        }
        drop(guard);
        reserve_inner(this, end, width, usize::MAX)?;
    }
}

pub(in crate::misc) unsafe extern "win64" fn push_back(
    this: *mut Vector,
    width: usize,
    idx: *mut usize,
) -> *mut c_void {
    if this.is_null() || idx.is_null() {
        return ptr::null_mut();
    }
    match claim(this, Growth::By(1), width)
        .and_then(|(v, _)| Ok((v.early_size, v.address(v.early_size, width)?)))
    {
        Ok((old, data)) => {
            idx.write_unaligned(old);
            data as *mut c_void
        }
        Err(e) => {
            e.raise();
            ptr::null_mut()
        }
    }
}

// Split a requested half-open interval at segment boundaries. The first two
// elements share segment 0, subsequent segments begin at powers of two.
fn ranges(start: usize, end: usize) -> impl DoubleEndedIterator<Item = (usize, usize)> {
    (0..block_count(end)).filter_map(move |i| {
        let lo = block_start(i).max(start);
        let hi = 1usize
            .checked_shl((i + 1) as u32)
            .unwrap_or(usize::MAX)
            .min(end);
        (lo < hi).then_some((lo, hi))
    })
}

unsafe fn copy_range(
    dest: Vector,
    src: Vector,
    start: usize,
    end: usize,
    width: usize,
    callback: usize,
) -> Result<(), Error> {
    if start < end && callback == 0 {
        return Err(Error::Callback);
    }
    for (lo, hi) in ranges(start, end) {
        let out = dest.address(lo, width)?;
        let input = src.address(lo, width)?;
        crate::call_guest8(
            callback,
            out as u64,
            input as u64,
            (hi - lo) as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
    Ok(())
}

unsafe fn grow(
    this: *mut Vector,
    growth: Growth,
    width: usize,
    callback: usize,
    value: *const c_void,
) -> usize {
    let result = (|| {
        if callback == 0 && !matches!(growth, Growth::By(0) | Growth::AtLeast(0)) {
            return Err(Error::Callback);
        }
        let (v, end) = claim(this, growth, width)?;
        for (lo, hi) in ranges(v.early_size, end) {
            let out = v.address(lo, width)?;
            crate::call_guest8(
                callback,
                out as u64,
                value as u64,
                (hi - lo) as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
        Ok(v.early_size)
    })();
    result.unwrap_or_else(|e| {
        e.raise();
        usize::MAX
    })
}

pub(in crate::misc) unsafe extern "win64" fn grow_by(
    this: *mut Vector,
    count: usize,
    width: usize,
    callback: usize,
    value: *const c_void,
) -> usize {
    grow(this, Growth::By(count), width, callback, value)
}

pub(in crate::misc) unsafe extern "win64" fn grow_to_at_least(
    this: *mut Vector,
    count: usize,
    width: usize,
    callback: usize,
    value: *const c_void,
) -> usize {
    grow(this, Growth::AtLeast(count), width, callback, value)
}

// Clear, resize, assignment, swap and compaction require exclusive access
// from the calling template. Only growth, push and queries can race.
unsafe fn shrink(
    this: *mut Vector,
    v: Vector,
    new_len: usize,
    width: usize,
    destroy: usize,
) -> Result<(), Error> {
    if new_len < v.early_size && destroy == 0 {
        return Err(Error::Callback);
    }
    for (lo, hi) in ranges(new_len, v.early_size).rev() {
        let addr = v.address(lo, width)?;
        crate::call_guest8(destroy, addr as u64, (hi - lo) as u64, 0, 0, 0, 0, 0, 0);
        ptr::addr_of_mut!((*this).early_size).write_unaligned(lo);
    }
    Ok(())
}

pub(in crate::misc) unsafe extern "win64" fn clear(this: *mut Vector, destroy: usize) -> usize {
    if this.is_null() {
        return 0;
    }
    let v = this.read_unaligned();
    // A full clear always starts at offset zero in every segment.
    if let Err(e) = shrink(this, v, 0, 0, destroy) {
        e.raise();
        return 0;
    }
    v.allocated(this)
}

pub(in crate::misc) unsafe extern "win64" fn resize(
    this: *mut Vector,
    new_len: usize,
    width: usize,
    max: usize,
    destroy: usize,
    callback: usize,
    value: *const c_void,
) {
    if this.is_null() {
        return;
    }
    if let Err(e) = checked_blocks(new_len, width, max) {
        e.raise();
        return;
    }
    let v = this.read_unaligned();
    if new_len > v.early_size {
        grow_to_at_least(this, new_len, width, callback, value);
    } else if let Err(e) = shrink(this, v, new_len, width, destroy) {
        e.raise();
    }
}

unsafe fn transfer(
    this: *mut Vector,
    other: *const Vector,
    width: usize,
    destroy: usize,
    assign: usize,
    copy: usize,
    constructing: bool,
) -> Result<(), Error> {
    let source = other.read_unaligned();
    let old = if constructing {
        0
    } else {
        this.read_unaligned().early_size
    };
    let new_len = source.early_size;
    let overlap = old.min(new_len);
    reserve_inner(this, new_len, width, usize::MAX)?;
    let dest = this.read_unaligned();
    copy_range(dest, source, 0, overlap, width, assign)?;
    if old > new_len {
        shrink(this, dest, new_len, width, destroy)?;
    } else {
        copy_range(dest, source, old, new_len, width, copy)?;
        ptr::addr_of_mut!((*this).early_size).write_unaligned(new_len);
    }
    Ok(())
}

pub(in crate::misc) unsafe extern "win64" fn copy(
    this: *mut Vector,
    other: *const Vector,
    width: usize,
    copy: usize,
) {
    if this.is_null() || other.is_null() || ptr::eq(this, other) {
        return;
    }
    if let Err(e) = transfer(this, other, width, 0, 0, copy, true) {
        e.raise();
    }
}

pub(in crate::misc) unsafe extern "win64" fn assign(
    this: *mut Vector,
    other: *const Vector,
    width: usize,
    destroy: usize,
    assign: usize,
    copy: usize,
) {
    if this.is_null() || other.is_null() || ptr::eq(this, other) {
        return;
    }
    if let Err(e) = transfer(this, other, width, destroy, assign, copy, false) {
        e.raise();
    }
}

pub(in crate::misc) unsafe extern "win64" fn swap(this: *mut Vector, other: *mut Vector) {
    if this.is_null() || other.is_null() || this == other {
        return;
    }
    let mut left = this.read_unaligned();
    let mut right = other.read_unaligned();
    if left.segment == inline(this) {
        left.segment = inline(other);
    }
    if right.segment == inline(other) {
        right.segment = inline(this);
    }
    this.write_unaligned(right);
    other.write_unaligned(left);
}

unsafe fn compact_inner(
    this: *mut Vector,
    width: usize,
    out: *mut CompactBlock,
    destroy: usize,
    copy: usize,
) -> Result<*mut c_void, Error> {
    let v = this.read_unaligned();
    let used = checked_blocks(v.early_size, width, usize::MAX)?;
    let allocated = v.allocated(this);
    if allocated == 0 || (allocated == used && used == v.first_block) {
        return Ok(ptr::null_mut());
    }
    if used > allocated {
        return Err(Error::Table);
    }
    let mut prior = CompactBlock {
        first_block: v.first_block,
        blocks: [0; SEGMENTS],
    };
    let keep = if v.first_block == used { used } else { 0 };
    for i in keep..allocated {
        prior.blocks[i] = v.segment.add(i).read_unaligned();
    }
    if used > 0 && keep == 0 {
        if v.allocator == 0 || destroy == 0 || copy == 0 {
            return Err(Error::Callback);
        }
        // Allocate first so a failed compaction leaves every old block live.
        let base =
            crate::call_guest8(v.allocator, this as u64, 1u64 << used, 0, 0, 0, 0, 0, 0) as usize;
        if base <= ALLOCATING {
            return Err(Error::Allocation);
        }
        let mut old = v;
        old.segment = prior.blocks.as_mut_ptr();
        for block in 0..used {
            let offset = block_start(block) * width;
            v.segment
                .add(block)
                .write_unaligned(base.checked_add(offset).ok_or(Error::Bounds)?);
        }
        ptr::addr_of_mut!((*this).first_block).write_unaligned(used);
        copy_range(v, old, 0, v.early_size, width, copy)?;
        for (lo, hi) in ranges(0, v.early_size) {
            let src = old.address(lo, width)?;
            crate::call_guest8(destroy, src as u64, (hi - lo) as u64, 0, 0, 0, 0, 0, 0);
        }
    } else if used == 0 {
        ptr::addr_of_mut!((*this).first_block).write_unaligned(0);
    }
    for block in used..allocated {
        v.segment.add(block).write_unaligned(0);
    }
    out.write_unaligned(prior);
    Ok(out.cast())
}

pub(in crate::misc) unsafe extern "win64" fn compact(
    this: *mut Vector,
    width: usize,
    out: *mut c_void,
    destroy: usize,
    copy: usize,
) -> *mut c_void {
    if this.is_null() || out.is_null() {
        return ptr::null_mut();
    }
    compact_inner(this, width, out.cast(), destroy, copy).unwrap_or_else(|e| {
        e.raise();
        ptr::null_mut()
    })
}

#[cfg(test)]
mod tests {
    // v4 ABI test cases in Wine 12.0-rc2 dlls/msvcp120/tests/msvcp120.c,
    // Copyright 2014 Yifu Wang for ESRI (LGPL-2.1-or-later).
    use super::*;

    #[test]
    fn vector_abi_and_exports() {
        macro_rules! check {
            ($name:literal, $function:ident, $ty:ty) => {{
                let entry: $ty = $function;
                for dll in [
                    "msvcp100.dll",
                    "msvcp110.dll",
                    "msvcp120.dll",
                    "concrt140.dll",
                ] {
                    assert_eq!(crate::lookup(dll, $name), Some(entry as *const ()), "{dll}");
                }
            }};
        }
        type Grow =
            unsafe extern "win64" fn(*mut Vector, usize, usize, usize, *const c_void) -> usize;
        check!(
            "?_Internal_throw_exception@_Concurrent_vector_base_v4@details@Concurrency@@IEBAX_K@Z",
            throw_exception,
            unsafe extern "win64" fn(*const Vector, usize)
        );
        unsafe {
            throw_exception(ptr::null(), 3);
            throw_exception(ptr::null(), 0x1_0000_0000);
        }
        check!(
            "?_Segment_index_of@_Concurrent_vector_base_v4@details@Concurrency@@KA_K_K@Z",
            segment_index,
            unsafe extern "win64" fn(usize) -> usize
        );
        check!(
            "??1_Concurrent_vector_base_v4@details@Concurrency@@IEAA@XZ",
            dtor,
            unsafe extern "win64" fn(*mut Vector)
        );
        check!(
            "?_Internal_capacity@_Concurrent_vector_base_v4@details@Concurrency@@IEBA_KXZ",
            capacity,
            unsafe extern "win64" fn(*const Vector) -> usize
        );
        check!(
            "?_Internal_reserve@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00@Z",
            reserve,
            unsafe extern "win64" fn(*mut Vector, usize, usize, usize)
        );
        check!(
            "?_Internal_clear@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_KP6AXPEAX_K@Z@Z",
            clear,
            unsafe extern "win64" fn(*mut Vector, usize) -> usize
        );
        check!("?_Internal_compact@_Concurrent_vector_base_v4@details@Concurrency@@IEAAPEAX_KPEAXP6AX10@ZP6AX1PEBX0@Z@Z", compact, unsafe extern "win64" fn(*mut Vector, usize, *mut c_void, usize, usize) -> *mut c_void);
        check!("?_Internal_copy@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEBV123@_KP6AXPEAXPEBX1@Z@Z", copy, unsafe extern "win64" fn(*mut Vector, *const Vector, usize, usize));
        check!("?_Internal_assign@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEBV123@_KP6AXPEAX1@ZP6AX2PEBX1@Z5@Z", assign, unsafe extern "win64" fn(*mut Vector, *const Vector, usize, usize, usize, usize));
        check!("?_Internal_grow_by@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_K_K0P6AXPEAXPEBX0@Z2@Z", grow_by, Grow);
        check!("?_Internal_grow_to_at_least_with_result@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_K_K0P6AXPEAXPEBX0@Z2@Z", grow_to_at_least, Grow);
        check!("?_Internal_push_back@_Concurrent_vector_base_v4@details@Concurrency@@IEAAPEAX_KAEA_K@Z", push_back, unsafe extern "win64" fn(*mut Vector, usize, *mut usize) -> *mut c_void);
        check!("?_Internal_resize@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00P6AXPEAX0@ZP6AX1PEBX0@Z3@Z", resize, unsafe extern "win64" fn(*mut Vector, usize, usize, usize, usize, usize, *const c_void));
        // Separate codegen units may contain distinct copies of the same
        // swap function. Verify the actual effect through each DLL's export.
        type Swap = unsafe extern "win64" fn(*mut Vector, *mut Vector);
        let _: Swap = swap;
        let symbol =
            "?_Internal_swap@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEAV123@@Z";
        for dll in [
            "msvcp100.dll",
            "msvcp110.dll",
            "msvcp120.dll",
            "concrt140.dll",
        ] {
            unsafe {
                let resolved: Swap = std::mem::transmute(
                    crate::lookup(dll, symbol).unwrap_or_else(|| panic!("{dll}!{symbol}")),
                );
                let mut a = [0x57; 58];
                let mut b = [0x39; 58];
                let left = create(&mut a);
                let right = create(&mut b);
                reserve(left, 4, 4, 16);
                reserve(right, 9, 4, 16);
                let expanded = right.read_unaligned().segment;
                assert_ne!(expanded, inline(right));
                resolved(left, right);
                assert_eq!((capacity(left), capacity(right)), (16, 4));
                assert_eq!(left.read_unaligned().segment, expanded);
                assert_eq!(right.read_unaligned().segment, inline(right));
                resolved(left, left);
                assert_eq!(capacity(left), 16);
                dispose(left);
                dispose(right);
                assert_eq!((a[0], a[57], b[0], b[57]), (0x57, 0x57, 0x39, 0x39));
            }
        }
    }

    // Use intentionally unaligned guest elements and unaligned vector storage.
    unsafe extern "win64" fn alloc(this: *const Vector, len: usize) -> *mut u8 {
        let _ = capacity(this); // An allocator can query its own container.
        let p = crate::heap::alloc(1 + len * 4, true).cast::<u8>();
        if p.is_null() {
            p
        } else {
            p.add(1)
        }
    }

    unsafe extern "win64" fn reject(_this: *const Vector, _len: usize) -> *mut u8 {
        ptr::null_mut()
    }

    unsafe extern "win64" fn fill(out: *mut u32, value: *const u32, len: usize) {
        let item = value.read_unaligned();
        for i in 0..len {
            out.add(i).write_unaligned(item);
        }
    }

    unsafe extern "win64" fn duplicate(out: *mut u32, from: *const u32, len: usize) {
        for i in 0..len {
            out.add(i).write_unaligned(from.add(i).read_unaligned());
        }
    }

    unsafe extern "win64" fn assign_distinct(out: *mut u32, from: *const u32, len: usize) {
        for i in 0..len {
            out.add(i)
                .write_unaligned(from.add(i).read_unaligned() + 100);
        }
    }

    unsafe extern "win64" fn destroy(out: *mut u32, len: usize) {
        for i in 0..len {
            out.add(i).write_unaligned(u32::MAX);
        }
    }

    unsafe fn create(bytes: &mut [u8; 58]) -> *mut Vector {
        let this = bytes.as_mut_ptr().add(1).cast::<Vector>();
        this.write_unaligned(Vector {
            allocator: alloc as *const () as usize,
            storage: [0; INLINE],
            first_block: 0,
            early_size: 0,
            segment: inline(this),
        });
        this
    }

    unsafe fn free_blocks(first_block: usize, blocks: *const usize, count: usize) {
        for i in 0..count {
            let address = blocks.add(i).read_unaligned();
            if address != 0 && (i == 0 || i >= first_block) {
                assert!(crate::heap::free((address as *mut u8).sub(1).cast()));
            }
        }
    }

    unsafe fn dispose(this: *mut Vector) {
        let count = clear(this, destroy as *const () as usize);
        let v = this.read_unaligned();
        free_blocks(v.first_block, v.segment, count);
        dtor(this);
    }

    unsafe fn at(this: *const Vector, index: usize) -> u32 {
        let address = this.read_unaligned().address(index, 4).unwrap();
        (address as *const u32).read_unaligned()
    }

    #[test]
    fn segment_number_limits_and_failed_reservation_recovery() {
        unsafe {
            for (index, expected) in [
                (0, 0),
                (1, 0),
                (2, 1),
                (3, 1),
                (4, 2),
                (8, 3),
                (1usize << 32, 32),
                (usize::MAX, 63),
            ] {
                assert_eq!(segment_index(index), expected);
            }
            let mut bytes = [0x88u8; 58];
            let this = create(&mut bytes);
            assert!(push_back(this, 4, ptr::null_mut()).is_null());
            assert_eq!(reserve_inner(this, 11, 4, 10), Err(Error::Bounds));
            assert_eq!(
                reserve_inner(this, usize::MAX, 1, usize::MAX),
                Err(Error::Table)
            );
            assert_eq!(reserve_inner(this, 4, usize::MAX, 4), Err(Error::Bounds));
            assert_eq!(reserve_inner(this, 4, 0, 4), Err(Error::Bounds));
            ptr::addr_of_mut!((*this).allocator).write_unaligned(reject as *const () as usize);
            assert_eq!(reserve_inner(this, 5, 4, 10), Err(Error::Allocation));
            assert_eq!(this.read_unaligned().first_block, 0);
            assert_eq!(this.read_unaligned().storage, [0; INLINE]);
            assert_eq!(capacity(this), 0);
            ptr::addr_of_mut!((*this).allocator).write_unaligned(alloc as *const () as usize);
            reserve(this, 9, 4, 16);
            let v = this.read_unaligned();
            assert_ne!(v.segment, inline(this));
            assert_eq!(v.segment as usize % 64, 0);
            assert_eq!((v.first_block, v.early_size, capacity(this)), (4, 0, 16));
            for i in 1..4 {
                assert_eq!(
                    v.segment.add(i).read_unaligned(),
                    v.storage[0] + (4usize << i)
                );
            }
            for i in 4..SEGMENTS {
                assert_eq!(v.segment.add(i).read_unaligned(), 0);
            }
            assert_eq!(clear(this, 0), 4);
            dispose(this);
            assert_eq!((bytes[0], bytes[57]), (0x88, 0x88));
        }
    }

    #[test]
    fn reservations_growth_partial_shrink_and_unaligned_index() {
        unsafe {
            let mut bytes = [0u8; 58];
            let this = create(&mut bytes);
            let fill = fill as *const () as usize;
            let destroy = destroy as *const () as usize;
            let mut out = [0xbbu8; 10];
            let idx = out.as_mut_ptr().add(1).cast();
            for value in 0..3u32 {
                let data = push_back(this, 4, idx);
                assert_eq!(idx.read_unaligned(), value as usize);
                data.cast::<u32>().write_unaligned(value);
            }
            assert_eq!((out[0], out[9]), (0xbb, 0xbb));
            assert_eq!(this.read_unaligned().first_block, 1);
            let val = 7u32;
            let src = ptr::addr_of!(val).cast();
            assert_eq!(grow_by(this, 3, 4, fill, src), 3);
            assert_eq!(grow_by(this, 0, 4, 0, ptr::null()), 6);
            assert_eq!(grow_to_at_least(this, 4, 4, fill, src), 6);
            assert_eq!(capacity(this), 8);
            assert_eq!(this.read_unaligned().segment, inline(this));
            assert_eq!(at(this, 2), 2);
            assert_eq!(at(this, 3), 7);
            assert_eq!(at(this, 5), 7);
            resize(this, 5, 4, 20, destroy, fill, src);
            assert_eq!((at(this, 4), at(this, 5), at(this, 6)), (7, u32::MAX, 0));
            assert_eq!(grow_to_at_least(this, 9, 4, fill, src), 5);
            assert_eq!(at(this, 8), 7);
            resize(this, 1, 4, 20, destroy, fill, src);
            assert_eq!(at(this, 0), 0);
            for i in 1..9 {
                assert_eq!(at(this, i), u32::MAX);
            }
            resize(this, 3, 4, 20, destroy, fill, src);
            assert_eq!(at(this, 2), 7);
            assert_eq!(clear(this, destroy), 4);
            assert_eq!(this.read_unaligned().early_size, 0);
            dispose(this);
        }
    }

    #[test]
    fn assignment_constructs_only_new_slots_and_swap_rebases_inline_table() {
        unsafe {
            let mut a = [0u8; 58];
            let mut b = [0u8; 58];
            let src = create(&mut a);
            let dst = create(&mut b);
            let copy_cb = duplicate as *const () as usize;
            let assign_cb = assign_distinct as *const () as usize;
            let destroy = destroy as *const () as usize;
            let fill = fill as *const () as usize;
            let value = 11u32;
            let val = ptr::addr_of!(value).cast();
            grow_by(src, 5, 4, fill, val);
            copy(dst, src, 4, copy_cb);
            assert_eq!(
                (
                    dst.read_unaligned().first_block,
                    dst.read_unaligned().early_size
                ),
                (3, 5)
            );
            resize(dst, 3, 4, 16, destroy, fill, val);
            assign(dst, src, 4, destroy, assign_cb, copy_cb);
            assert_eq!((at(dst, 2), at(dst, 3), at(dst, 4)), (111, 11, 11));
            resize(src, 4, 4, 16, destroy, fill, val);
            assign(dst, src, 4, destroy, assign_cb, copy_cb);
            assert_eq!((at(dst, 3), at(dst, 4), at(dst, 5)), (111, u32::MAX, 0));
            reserve(src, 9, 4, 16);
            let expanded = src.read_unaligned().segment;
            swap(src, dst);
            assert_eq!(src.read_unaligned().segment, inline(src));
            assert_eq!(dst.read_unaligned().segment, expanded);
            assert_eq!((at(src, 3), at(dst, 3)), (111, 11));
            swap(src, dst);
            assert_eq!(dst.read_unaligned().segment, inline(dst));
            dispose(src);
            dispose(dst);
        }
    }

    #[test]
    fn compact_returns_exact_old_block_ownership_and_preserves_live_values() {
        unsafe {
            let mut bytes = [0u8; 58];
            let this = create(&mut bytes);
            let mut spare = [0x93u8; 522];
            let output = spare.as_mut_ptr().add(1).cast::<CompactBlock>();
            let clear_fn = destroy as *const () as usize;
            let copy_fn = duplicate as *const () as usize;
            let val = 23u32;
            let fill = fill as *const () as usize;
            grow_by(this, 1, 4, fill, ptr::addr_of!(val).cast());
            grow_by(this, 8, 4, fill, ptr::addr_of!(val).cast());
            assert_eq!(this.read_unaligned().first_block, 1);
            ptr::addr_of_mut!((*this).allocator).write_unaligned(reject as *const () as usize);
            assert_eq!(
                compact_inner(this, 4, output, clear_fn, copy_fn),
                Err(Error::Allocation)
            );
            assert_eq!(at(this, 8), 23);
            ptr::addr_of_mut!((*this).allocator).write_unaligned(alloc as *const () as usize);
            assert_eq!(
                compact(this, 4, output.cast(), clear_fn, copy_fn),
                output.cast()
            );
            let old = output.read_unaligned();
            assert_eq!((spare[0], spare[521]), (0x93, 0x93));
            assert_eq!(old.first_block, 1);
            assert!(old.blocks[..4].iter().all(|&block| block != 0));
            assert!(old.blocks[4..].iter().all(|&block| block == 0));
            assert_eq!((old.blocks[3] as *const u32).read_unaligned(), u32::MAX);
            assert_eq!(this.read_unaligned().first_block, 4);
            assert_eq!((at(this, 0), at(this, 8)), (23, 23));
            free_blocks(old.first_block, old.blocks.as_ptr(), SEGMENTS);
            assert!(compact(this, 4, output.cast(), clear_fn, copy_fn).is_null());
            reserve(this, 17, 4, 32);
            assert_eq!(
                compact(this, 4, output.cast(), clear_fn, copy_fn),
                output.cast()
            );
            let excess = output.read_unaligned();
            assert!(excess.blocks[..4].iter().all(|&block| block == 0));
            assert_ne!(excess.blocks[4], 0);
            free_blocks(excess.first_block, excess.blocks.as_ptr(), SEGMENTS);
            assert_eq!(clear(this, clear_fn), 4);
            assert_eq!(
                compact(this, 4, output.cast(), clear_fn, copy_fn),
                output.cast()
            );
            let drained = output.read_unaligned();
            assert_eq!(capacity(this), 0);
            free_blocks(drained.first_block, drained.blocks.as_ptr(), SEGMENTS);
            dispose(this);
        }
    }

    #[test]
    fn parallel_push_reserves_disjoint_slots_through_table_expansion() {
        unsafe {
            let mut bytes = [0u8; 58];
            let this = create(&mut bytes);
            let addr = this as usize;
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(move || {
                        for _ in 0..257 {
                            let mut index = usize::MAX;
                            let slot = push_back(addr as *mut Vector, 4, &mut index);
                            slot.cast::<u32>().write_unaligned(index as u32 + 1);
                        }
                    });
                }
            });
            assert_eq!(
                (this.read_unaligned().early_size, capacity(this)),
                (1028, 2048)
            );
            for i in 0..1028 {
                assert_eq!(at(this, i), i as u32 + 1);
            }
            dispose(this);
        }
    }
}
