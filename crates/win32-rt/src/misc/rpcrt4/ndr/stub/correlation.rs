//! NDR32 /robust size_is and length_is validation for local buffers.
//! Microsoft Learn, Correlation Descriptors, describes the Early and
//! DontCheck bits and deferred validation after unmarshalling. Field layout
//! and initialization adapted from Wine 12.0-rc2 include/rpcndr.h (Copyright
//! 2000 Francois Gouget), dlls/rpcrt4/ndr_marshall.c (Copyright 2002 Greg
//! Turner, 2003-2006 CodeWeavers). LGPL-2.1-or-later.
//!
//! Keep deferred checks outside guest memory. pCorrInfo identifies the
//! caller's borrowed cache, which must never be freed by the runtime.

use super::super::LIMIT;
use super::values::Bound;
use super::*;
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const INCREMENT: usize = 96;
const STACK: usize = 136;
const HAS_NEW_DESCRIPTORS: u16 = 1 << 5;
const CACHE: usize = 296;
const EARLY: u16 = 1;
const DONT_CHECK: u16 = 8;

#[derive(Clone, Copy)]
struct Expression {
    bound: Bound,
    flags: u16,
}

// Index 0 is maximum capacity, index 1 is actual count.
#[derive(Clone, Default)]
pub(super) struct Checks([Option<Expression>; 2]);

struct Deferred {
    bound: Bound,
    count: usize,
    variance: bool,
}

struct Batch {
    stack: usize,
    cache: usize,
    checks: Vec<Deferred>,
}

static PENDING: OnceLock<Mutex<HashMap<usize, Batch>>> = OnceLock::new();

pub(super) fn reset(stub: usize) {
    if let Some(pending) = PENDING.get() {
        defer_lock(pending).remove(&stub);
    }
}

pub(in super::super::super) unsafe fn initialize(
    stub: usize,
    cache: usize,
    size: u32,
    reserved: u32,
) -> Result<()> {
    if reserved != 0 {
        return Err(UNSUPPORTED);
    }
    access(stub, CACHE + 8, true)?;
    if size != 0 {
        access(cache, size as usize, true)?;
    }
    let flags = read::<u16>(stub, FLAGS)?;
    let increment = read::<u8>(stub, INCREMENT)?;
    reset(stub);
    if increment == 0 {
        set(stub, INCREMENT, 2u8);
    }
    set(stub, FLAGS, flags | HAS_NEW_DESCRIPTORS);
    set(stub, CACHE, cache);
    Ok(())
}

impl Checks {
    pub(super) unsafe fn parse(
        &mut self,
        stub: usize,
        format: usize,
        at: usize,
        variance: bool,
    ) -> Result<Bound> {
        let bound = Bound::parse(format, at)?;
        if matches!(bound, Bound::Correlation { .. })
            && read::<u8>(stub, INCREMENT)? == 2
            && read::<u16>(stub, FLAGS)? & HAS_NEW_DESCRIPTORS != 0
        {
            let flags = read::<u16>(format, at + 4)?;
            if flags & !(EARLY | DONT_CHECK) != 0 {
                // Async split stacks, iid_is and extended ranges require
                // different comparison rules.
                return Err(UNSUPPORTED);
            }
            if flags & DONT_CHECK == 0 {
                self.0[usize::from(variance)] = Some(Expression { bound, flags });
            }
        }
        Ok(bound)
    }

    pub(super) unsafe fn validate(
        &self,
        stub: usize,
        maximum: usize,
        actual: usize,
        fixed_checked: bool,
    ) -> Result<()> {
        for (i, expr) in self.0.iter().enumerate() {
            let Some(Expression { bound, flags }) = *expr else {
                continue;
            };
            let Bound::Correlation { ty, .. } = bound else {
                return Err(BAD);
            };
            match ty & 0xf0 {
                // Flat conformant structs were checked directly against
                // the fixed fields by Layout::wire, before any copies.
                0 if fixed_checked => continue,
                0x20 if ty & 15 != 11 => (),
                _ => return Err(UNSUPPORTED),
            }
            if read::<usize>(stub, STACK)? == 0 {
                // MaxCount and ActualCount are wire-derived and therefore
                // cannot serve as independent proof of an input bound.
                return Err(BAD);
            }
            if flags & EARLY != 0 && bound.get(stub, 0, i != 0)? != [maximum, actual][i] {
                return Err(BAD);
            }
        }
        Ok(())
    }

    // Called only after the wire, output and all immediate constraints have
    // been validated. A sizing pass never creates deferred records.
    pub(super) unsafe fn enqueue(
        &self,
        stub: usize,
        maximum: usize,
        actual: usize,
        existing: Option<(usize, usize)>,
    ) -> Result<()> {
        let late = self.0.map(|entry| {
            entry.filter(|expr| {
                expr.flags & EARLY == 0
                    && matches!(expr.bound, Bound::Correlation { ty, .. } if ty & 0xf0 == 0x20)
            })
        });
        let count = late.iter().flatten().count();
        if count == 0 {
            return Ok(());
        }
        if late[0].is_some() {
            if let Some((dst, capacity)) = existing {
                // A size_is parameter which has not arrived yet cannot
                // authorize a copy into arbitrary caller-supplied storage.
                if !crate::heap::size(dst as _).is_some_and(|size| size >= capacity) {
                    return Err(BAD);
                }
            }
        }
        let stack = read::<usize>(stub, STACK)?;
        let cache = read::<usize>(stub, CACHE)?;
        let mut pending = defer_lock(PENDING.get_or_init(Default::default));
        if !pending.contains_key(&stub) {
            pending.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        }
        let batch = pending.entry(stub).or_insert_with(|| Batch {
            stack,
            cache,
            checks: Vec::new(),
        });
        if batch.stack != stack || batch.cache != cache {
            return Err(BAD);
        }
        if batch.checks.len() + count > LIMIT / size_of::<Deferred>() {
            return Err(OUT_OF_MEMORY);
        }
        batch.checks.try_reserve(count).map_err(|_| OUT_OF_MEMORY)?;
        for (i, item) in late.into_iter().enumerate() {
            if let Some(expr) = item {
                batch.checks.push(Deferred {
                    bound: expr.bound,
                    count: [maximum, actual][i],
                    variance: i != 0,
                });
            }
        }
        Ok(())
    }
}

pub(in super::super::super) unsafe fn pass(stub: usize) -> Result<()> {
    access(stub, CACHE + 8, false)?;
    let Some(pending) = PENDING.get() else {
        return Ok(());
    };
    let mut pending = defer_lock(pending);
    let Some(batch) = pending.get(&stub) else {
        return Ok(());
    };
    if read::<usize>(stub, STACK)? != batch.stack
        || read::<usize>(stub, CACHE)? != batch.cache
        || read::<u16>(stub, FLAGS)? & HAS_NEW_DESCRIPTORS == 0
        || read::<u8>(stub, INCREMENT)? != 2
    {
        return Err(BAD);
    }
    // Only checked memory reads occur here. Callback expressions are
    // rejected at parse time, so no guest call runs while the map is locked.
    for check in &batch.checks {
        if check.bound.get(stub, 0, check.variance)? != check.count {
            return Err(BAD);
        }
    }
    pending.remove(&stub);
    Ok(())
}

pub(in super::super::super) unsafe fn free(stub: usize) -> Result<()> {
    access(stub, CACHE + 8, true)?;
    reset(stub);
    set(stub, CACHE, 0usize);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::super as rpc;
    use super::*;
    use values::Kind;

    const ARRAY: [u8; 12] = [0x1b, 3, 4, 0, 0x29, 0, 0, 0, 1, 0, 9, 0x5b];
    const SLICE: [u8; 18] = [
        0x1c, 3, 4, 0, 0x29, 0, 0, 0, 1, 0, 0x29, 0x54, 8, 0, 0, 0, 9, 0x5b,
    ];

    struct Call {
        stub: [u8; 402],
        cache: [u8; 258],
        stack: [u8; 18],
        wire: [u32; 5],
        slot: usize,
    }

    impl Call {
        unsafe fn new() -> Box<Self> {
            let mut call = Box::new(Self {
                stub: [0; 402],
                cache: [0x74; 258],
                stack: [0; 18],
                wire: [2, 17, 31, 0, 0],
                slot: 0,
            });
            let stub = call.address();
            let bytes = call.wire.as_mut_ptr() as usize;
            set(stub, BUFFER, [bytes, bytes, bytes + 20]);
            set(stub, STACK, call.stack.as_mut_ptr().add(1) as usize);
            rpc::NdrCorrelationInitialize(stub as _, call.cache.as_mut_ptr().add(1), 256, 0);
            call
        }

        fn address(&mut self) -> usize {
            self.stub.as_mut_ptr() as usize + 1
        }

        fn count(&mut self, count: u32) {
            self.stack[1..5].copy_from_slice(&count.to_le_bytes());
        }

        unsafe fn decode(&mut self, kind: Kind, format: &[u8]) -> Result<*mut u8> {
            values::unmarshal(
                kind,
                self.address(),
                ptr::addr_of_mut!(self.slot) as usize,
                format.as_ptr() as usize,
                false,
            )
        }
    }

    #[test]
    fn early_size_is_checked_before_copying_or_advancing() {
        unsafe {
            let mut call = Call::new();
            let stub = call.address();
            let mut out = [0xccu32; 3];
            call.slot = out.as_mut_ptr() as usize;
            call.count(1);
            assert_eq!(call.decode(Kind::ConformantArray, &ARRAY), Err(BAD));
            assert_eq!(read::<usize>(stub, BUFFER), Ok(call.wire.as_ptr() as usize));
            assert_eq!(out, [0xcc; 3]);
            call.count(2);
            assert!(call
                .decode(Kind::ConformantArray, &ARRAY)
                .unwrap()
                .is_null());
            assert_eq!(out, [17, 31, 0xcc]);
            call.count(3);
            rpc::NdrCorrelationPass(stub as _);
            rpc::NdrCorrelationFree(stub as _);
            assert_eq!(read::<usize>(stub, CACHE), Ok(0));
            assert_eq!(call.cache, [0x74; 258]);
        }
    }

    #[test]
    fn late_size_is_independent_per_stub_and_consumed_on_success() {
        unsafe {
            let mut first = Call::new();
            let mut second = Call::new();
            let mut format = ARRAY;
            format[8] = 0;
            let mut out = [0xaa; 3];
            first.slot = out.as_mut_ptr() as usize;
            assert_eq!(first.decode(Kind::ConformantArray, &format), Err(BAD));
            assert_eq!(out, [0xaa; 3]);
            first.slot = 0;
            first.decode(Kind::ConformantArray, &format).unwrap();
            second.decode(Kind::ConformantArray, &format).unwrap();
            assert_eq!(first.slot, first.wire.as_ptr().add(1) as usize);
            first.count(1);
            second.count(2);
            assert_eq!(pass(first.address()), Err(BAD));
            assert_eq!(pass(second.address()), Ok(()));
            second.count(0);
            assert_eq!(pass(second.address()), Ok(()));
            assert_eq!(pass(first.address()), Err(BAD));
            first.count(2);
            assert_eq!(pass(first.address()), Ok(()));
            free(first.address()).unwrap();
            free(second.address()).unwrap();
        }
    }

    #[test]
    fn length_is_uses_its_own_dereferenced_stack_operand_and_cache() {
        unsafe {
            let mut call = Call::new();
            let s = call.address();
            let mut actual = 1u32;
            call.count(3);
            call.stack[9..17].copy_from_slice(&(ptr::addr_of_mut!(actual) as usize).to_le_bytes());
            call.wire = [3, 1, 2, 17, 31];
            let mut out = [0xaau32; 3];
            call.slot = out.as_mut_ptr() as usize;
            call.decode(Kind::ConformantVaryingArray, &SLICE).unwrap();
            assert_eq!(out, [0xaa, 17, 31]);
            assert_eq!(pass(s), Err(BAD));
            ptr::addr_of_mut!(actual).write(2);
            let address = read::<usize>(s, CACHE).unwrap();
            set(s, CACHE, address + 1);
            assert_eq!(pass(s), Err(BAD));
            set(s, CACHE, address);
            assert_eq!(pass(s), Ok(()));
            let bytes = call.wire.as_mut_ptr() as usize;
            set(s, BUFFER, bytes);
            call.decode(Kind::ConformantVaryingArray, &SLICE).unwrap();
            ptr::addr_of_mut!(actual).write(0);
            assert_eq!(pass(s), Err(BAD));
            free(s).unwrap();
            assert_eq!(pass(s), Ok(()));
            assert_eq!(call.cache, [0x74; 258]);
        }
    }

    #[test]
    fn no_check_does_not_disable_wire_bounds_and_split_stacks_are_rejected() {
        unsafe {
            let mut call = Call::new();
            let mut format = ARRAY;
            for flags in [2, 4, 0x10] {
                format[8] = flags;
                assert_eq!(
                    call.decode(Kind::ConformantArray, &format),
                    Err(UNSUPPORTED)
                );
            }
            format[8] = 8;
            call.wire[0] = 12;
            assert!(call.decode(Kind::ConformantArray, &format).is_err());
            call.wire[0] = 2;
            call.decode(Kind::ConformantArray, &format).unwrap();
            pass(call.address()).unwrap();
            free(call.address()).unwrap();
        }
    }

    #[test]
    fn complex_array_reuses_immediate_validation() {
        unsafe {
            let mut call = Call::new();
            let format = [
                0x21u8, 3, 0, 0, 0x29, 0, 0, 0, 1, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 9, 0x5b,
            ];
            let p = format.as_ptr() as usize;
            let s = call.address();
            let mut out = [0u32; 2];
            let mut slot = out.as_mut_ptr();
            let addr = ptr::addr_of_mut!(slot) as usize;
            assert_eq!(
                complex::unmarshal(complex::Form::Array, s, addr, p, false),
                Err(BAD)
            );
            assert_eq!(out, [0, 0]);
            call.count(2);
            complex::unmarshal(complex::Form::Array, s, addr, p, false).unwrap();
            assert_eq!(out, [17, 31]);
            free(s).unwrap();
        }
    }

    #[test]
    fn correlation_exports_resolve() {
        let _: unsafe extern "win64" fn(*mut u8, *mut u8, u32, u32) = rpc::NdrCorrelationInitialize;
        let _: [unsafe extern "win64" fn(*mut u8); 2] =
            [rpc::NdrCorrelationPass, rpc::NdrCorrelationFree];
        for (name, function) in [
            (
                "NdrCorrelationInitialize",
                rpc::NdrCorrelationInitialize as *const (),
            ),
            ("NdrCorrelationPass", rpc::NdrCorrelationPass as *const ()),
            ("NdrCorrelationFree", rpc::NdrCorrelationFree as *const ()),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(function), "{name}");
        }
    }
}
