//! Version-2 MIDL proxy methods. The format and dispatch algorithm follow
//! Wine 12.0-rc2 dlls/rpcrt4/{cproxy.c,ndr_stubless.c}, Copyright 2001 Ove
//! Kåven, TransGaming Technologies, 2003-2005 Robert Shearman for CodeWeavers,
//! 2009 Alexandre Julliard, include/rpcproxy.h, Copyright 2001 Ove Kaaven,
//! and tools/widl/proxy.c,
//! Copyright 2002 Ove Kaaven and 2004 Mike McCormack.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::super::factory::{is_proxy_method, proxy_owner, PROXY_SIZE};
use super::super::typeinfo::Image;
use super::{
    biased, builtin, check_syntax, client, guest_code, read, set, Format, Procedure, Result, Uuid, BAD,
    UNSUPPORTED,
};
use crate::Ptr;
use std::sync::Arc;

const VTABLE: usize = PROXY_SIZE + 16; // after pStublessProxyInfo and piid
const OUT_OF_MEMORY: i32 = 14;

// Win64 passes the object in RCX. The shared Oi2 decoder rejects non-integer
// register layouts and signatures larger than this eight-slot call window.
// Each private entry carries its method number, never a guest-provided VA.
unsafe extern "win64" fn entry<const N: usize>(
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
    g: u64,
    h: u64,
) -> isize {
    registered_stubless_call(N, [a, b, c, d, e, f, g, h])
}

macro_rules! methods {
    ($($index:literal),*) => { &[$(Ptr(entry::<$index> as *const ())),*] };
}
static METHODS: &[Ptr] = methods!(
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32
);

pub(in super::super) const MAX_SLOTS: usize = METHODS.len() + 3;

pub(in super::super) fn method(index: usize) -> Option<usize> {
    METHODS.get(index.checked_sub(3)?).map(|p| p.0 as usize)
}

#[derive(PartialEq, Eq)]
struct Slot {
    target: usize,
    server_target: usize,
    procedure: Option<Procedure>,
}

// Store the validated shape outside guest memory. The vtable itself is
// published as data in the same owned allocation as the proxy. This also
// handles a read-only compiler-generated proxy table without reprotecting
// pages, modifying the input image or generating executable trampolines.
#[derive(PartialEq, Eq)]
pub(in super::super) struct Table {
    generated: Option<Arc<Image>>,
    source: usize,
    stub: usize,
    header: [usize; 2],
    iid: Uuid,
    info: [usize; 6],
    slots: Vec<Slot>,
}

unsafe fn procedure(info: &[usize; 6], index: usize) -> Result<Procedure> {
    let [desc, string, offsets, syntax, count, syntaxes] = *info;
    if count != 0 || syntaxes != 0 {
        return Err(UNSUPPORTED);
    }
    check_syntax(syntax)?;
    let offset = biased::<u16>(offsets, index)?;
    if offset == u16::MAX {
        return Err(UNSUPPORTED);
    }
    let proc = Procedure::parse(desc, string, offset as usize)?;
    if proc.index != index {
        return Err(BAD);
    }
    Ok(proc)
}

// Both ends of an interpreted method must agree on the stack offsets,
// argument directions, scalar widths and method number. An explicit server
// entry is instead checked against the exact guest code pointer we saw.
unsafe fn server_target(stub: usize, index: usize, proc: &Procedure) -> Result<usize> {
    let dispatch = read::<usize>(stub, 24)?;
    let target = if dispatch == 0 { 0 } else { biased(dispatch, index)? };
    if dispatch == 0 || builtin(target) {
        let server = Procedure::load(stub, index)?;
        if !server.compatible(proc) {
            return Err(BAD);
        }
    } else if !guest_code(target) {
        return Err(BAD);
    }
    Ok(target)
}

impl Table {
    pub(in super::super) unsafe fn load(source: usize, stub: usize, count: usize) -> Result<Arc<Self>> {
        Self::from_source(source, stub, count, None)
    }

    pub(in super::super) unsafe fn generated(image: Arc<Image>) -> Result<Arc<Self>> {
        Self::from_source(image.source(), image.header(), image.count(), Some(image))
    }

    unsafe fn from_source(
        source: usize,
        stub: usize,
        count: usize,
        generated: Option<Arc<Image>>,
    ) -> Result<Arc<Self>> {
        if count > MAX_SLOTS {
            return Err(UNSUPPORTED);
        }
        let bytes = Format::new(source)?;
        let header = bytes.get::<[usize; 2]>(0)?;
        let iid = read::<Uuid>(header[1], 0)?;
        let info = read::<[usize; 6]>(header[0], 0)?;
        let mut slots = Vec::new();
        slots.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
        for index in 0..count {
            let target = bytes.get::<usize>(16 + index * 8)?;
            let slot = if target == usize::MAX {
                let method = method(index).ok_or(BAD)?;
                let proc = procedure(&info, index)?;
                Slot {
                    target: method,
                    server_target: server_target(stub, index, &proc)?,
                    procedure: Some(proc),
                }
            } else {
                if !is_proxy_method(index, target) && !guest_code(target) {
                    return Err(BAD);
                }
                Slot {
                    target,
                    server_target: 0,
                    procedure: None,
                }
            };
            slots.push(slot);
        }
        Ok(Arc::new(Self {
            generated,
            source,
            stub,
            header,
            iid,
            info,
            slots,
        }))
    }

    pub(in super::super) fn bytes(&self) -> usize {
        VTABLE + 8 * self.slots.len()
    }

    pub(in super::super) unsafe fn publish(&self, proxy: usize) -> usize {
        // Only called for a fresh private heap block of exactly bytes().
        set(proxy, PROXY_SIZE, self.header);
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.procedure.is_some() {
                crate::register_native_va(slot.target as u64, slot.target);
            }
            set(proxy, VTABLE + 8 * index, slot.target);
        }
        proxy + VTABLE
    }

    unsafe fn resolve(&self, proxy: usize, index: usize) -> Result<&Procedure> {
        if let Some(image) = &self.generated {
            image.validate()?;
        }
        let slot = self.slots.get(index).ok_or(BAD)?;
        let expected = slot.procedure.as_ref().ok_or(BAD)?;
        if read::<usize>(proxy, 8)? != proxy + VTABLE
            || read::<usize>(proxy, 24)? != self.header[1]
            || read::<[usize; 2]>(proxy, PROXY_SIZE)? != self.header
            || read::<usize>(proxy, VTABLE + 8 * index)? != slot.target
            || read::<[usize; 2]>(self.source, 0)? != self.header
            || read::<usize>(self.source, 16 + index * 8)? != usize::MAX
            || read::<Uuid>(self.header[1], 0)? != self.iid
            || read::<[usize; 6]>(self.header[0], 0)? != self.info
            || procedure(&self.info, index)? != *expected
            || read::<u32>(self.stub, 16)? as usize != self.slots.len()
            || read::<Uuid>(read(self.stub, 0)?, 0)? != self.iid
            || server_target(self.stub, index, expected)? != slot.server_target
        {
            return Err(BAD);
        }
        for (slot, unknown) in self.slots.iter().take(3).enumerate() {
            if read::<usize>(proxy, VTABLE + 8 * slot)? != unknown.target
                || read::<usize>(self.source, 16 + 8 * slot)? != unknown.target
                || !is_proxy_method(slot, unknown.target) && !guest_code(unknown.target)
            {
                return Err(BAD);
            }
        }
        Ok(expected)
    }
}

// COMBASE's numbered ObjectStublessClient entries have the same Win64
// calling convention. Reuse the factory-owned table, signature checks and
// HRESULT conversion, even when the caller resolved the entry by name.
pub(crate) unsafe fn registered_stubless_call(index: usize, args: [u64; 8]) -> isize {
    client::result(dispatch(index, args))
}

unsafe fn dispatch(index: usize, args: [u64; 8]) -> Result<u64> {
    let proxy = (args[0] as usize).checked_sub(8).ok_or(BAD)?;
    let owner = proxy_owner(proxy)?;
    let table = owner.table.as_ref().ok_or(BAD)?;
    let proc = table.resolve(proxy, index)?;
    client::execute(proc, args.as_ptr() as usize, None)
}
