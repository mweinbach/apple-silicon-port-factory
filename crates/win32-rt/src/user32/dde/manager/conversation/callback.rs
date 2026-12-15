//! Callback-side object lifetimes. Based on Wine 12.0-rc2
//! dlls/user32/dde_misc.c and dde_server.c, Copyright 1997 Alexandre
//! Julliard and Len White, 1999 Keith Matthews, 2000 Corel, 2001 Eric
//! Pouech and 2003-2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::sync::Arc;

/// Each internal reference owns its atom once, independently of the
/// application reference counts in DdeFreeStringHandle. Queued callbacks
/// keep their argument strings alive even after a service disconnects.
#[derive(Clone, Debug)]
pub(super) struct Name(Arc<Atom>);

#[derive(Debug)]
struct Atom(u16);

impl Drop for Atom {
    fn drop(&mut self) {
        unsafe {
            process::DeleteAtom(self.0);
        }
    }
}

impl Name {
    pub(super) fn handle(&self) -> usize {
        self.0 .0 as usize
    }

    pub(super) unsafe fn new(text: &[u16]) -> Option<Self> {
        if text.len() <= 1 || text.len() > 256 || text.last() != Some(&0) {
            return None;
        }
        let h = process::AddAtomW(text.as_ptr());
        (h != 0).then(|| Self(Arc::new(Atom(h))))
    }

    pub(super) unsafe fn retain(h: usize) -> Option<Self> {
        let value = Self::new(&atom_name(h)?)?;
        (h == value.handle()).then_some(value)
    }
}

pub(super) fn handle(value: &Option<Name>) -> usize {
    value.as_ref().map_or(0, Name::handle)
}

#[derive(Clone, Default)]
pub(super) struct Event {
    pub kind: u32,
    pub format: u32,
    pub conv: usize,
    pub first: Option<Name>,
    pub second: Option<Name>,
    pub context: Option<Context>,
    pub body: Option<Arc<Vec<u8>>>,
    pub token: usize,
    pub arg1: usize,
    pub arg2: usize,
}

pub(super) enum Answer {
    Value(usize),
    Data(Vec<u8>),
}

pub(super) unsafe fn take_data(
    id: u32,
    h: usize,
    format: Option<u32>,
    consume: bool,
) -> Result<Vec<u8>, u32> {
    let mut s = store();
    let d = s.data.get(&h).copied().ok_or(DMLERR_INVALIDPARAMETER)?;
    if !s.owned(id)
        || d.owner != id
        || d.borrowed
        || d.accesses != 0
        || format.is_some_and(|expected| d.format as u32 != expected)
    {
        return Err(DMLERR_INVALIDPARAMETER);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(d.size as usize)
        .map_err(|_| DMLERR_LOW_MEMORY)?;
    let data = d.lock(h).ok_or(DMLERR_MEMORY_ERROR)?;
    bytes.extend_from_slice(std::slice::from_raw_parts(data, d.size as usize));
    GlobalUnlock(h as HANDLE);
    if consume && !d.app_owned {
        if !GlobalFree(h as HANDLE).is_null() {
            return Err(DMLERR_MEMORY_ERROR);
        }
        s.data.remove(&h);
    }
    Ok(bytes)
}

struct Scope {
    id: u32,
    names: [usize; 2],
    data: usize,
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut s = store();
        if let Some(i) = s.instances.get_mut(&self.id) {
            i.callbacks -= 1;
            for name in self.names.into_iter().filter(|h| *h != 0) {
                let atom = name as u16;
                if let Some(n) = i.borrowed.get_mut(&atom) {
                    *n -= 1;
                    if *n == 0 {
                        i.borrowed.remove(&atom);
                    }
                }
            }
        }
        if let Some(d) = s.data.remove(&self.data) {
            unsafe {
                for _ in 0..d.accesses {
                    GlobalUnlock(self.data as HANDLE);
                }
                GlobalFree(self.data as HANDLE);
            }
        }
    }
}

impl Event {
    /// Called only on the target's queue. Do not hold the namespace mutex
    /// across guest code. A nested DDE API can query the active conversation,
    /// keep an HSZ or start an asynchronous operation.
    pub(super) unsafe fn invoke(mut self, id: u32) -> Result<Answer, u32> {
        let first = handle(&self.first);
        let second = handle(&self.second);
        let callback = {
            let mut s = store();
            let i = s.instances.get_mut(&id).ok_or(DMLERR_SERVER_DIED)?;
            if i.tid != crate::teb::thread_id() {
                return Err(DMLERR_SERVER_DIED);
            }
            if self.kind == XTYP_MONITOR {
                if i.flags & APPCLASS_MONITOR == 0 || i.closing || i.callbacks != 0
                    || !win32u::dde_error_subscribed(i.server, id)
                {
                    return Ok(Answer::Value(0));
                }
            } else if i.flags & APPCLASS_MONITOR != 0 {
                return Ok(Answer::Value(0));
            }
            if i.closing || i.callbacks >= 64 {
                return Err(DMLERR_REENTRANCY);
            }
            let flag = match self.kind {
                XTYP_CONNECT_CONFIRM => CBF_SKIP_CONNECT_CONFIRMS,
                XTYP_REGISTER => CBF_SKIP_REGISTRATIONS,
                XTYP_UNREGISTER => CBF_SKIP_UNREGISTRATIONS,
                XTYP_DISCONNECT => CBF_SKIP_DISCONNECTS,
                _ => 0,
            };
            if i.flags & flag != 0 {
                return Ok(Answer::Value(0));
            }
            i.callbacks += 1;
            for name in [first, second].into_iter().filter(|h| *h != 0) {
                *i.borrowed.entry(name as u16).or_default() += 1;
            }
            i.callback
        };
        let mut scope = Scope {
            id,
            names: [first, second],
            data: 0,
        };
        if let Callback::Guest(target) = callback {
            if !crate::user32::misc::can_invoke_guest_hooks_on_this_thread()
                || !crate::has_guest_dispatcher()
                || !crate::user32::is_validated_guest_wndproc_target(target)
            {
                return Err(DMLERR_DLL_USAGE);
            }
        }
        let data = if let Some(bytes) = self.body.as_deref() {
            let h = DdeCreateDataHandle(
                id,
                bytes.as_ptr(),
                bytes.len() as u32,
                0,
                second,
                self.format,
                0,
            );
            if h == 0 {
                return Err(DMLERR_MEMORY_ERROR);
            }
            let mut s = store();
            let d = s.data.get_mut(&h).unwrap();
            d.read_only = true;
            d.borrowed = true;
            scope.data = h;
            h
        } else {
            self.token
        };
        let arg1 = self
            .context
            .as_mut()
            .map_or(self.arg1, |ctx| ctx.as_mut_ptr() as usize);
        let result = match callback {
            Callback::Service(handler) => handler(id, self.kind, self.format, first, second),
            Callback::Guest(target) => crate::call_guest8(
                target,
                self.kind as u64,
                self.format as u64,
                self.conv as u64,
                first as u64,
                second as u64,
                data as u64,
                arg1 as u64,
                self.arg2 as u64,
            ) as usize,
        };
        if self.kind & 0xfc00 == 0x2000 && !matches!(result, 0 | usize::MAX) {
            let format = (self.kind != XTYP_WILDCONNECT).then_some(self.format);
            take_data(id, result, format, true).map(Answer::Data)
        } else {
            Ok(Answer::Value(result))
        }
    }

    pub(super) fn call(self, id: u32) -> Result<Answer, u32> {
        let tid = store().instances.get(&id).ok_or(DMLERR_SERVER_DIED)?.tid;
        message::OwnerSignal::call(tid, 5000, move || unsafe { self.invoke(id) })
            .unwrap_or(Err(DMLERR_SERVER_DIED))
    }

    pub(super) fn notify(self, id: u32) {
        let Some(tid) = store().instances.get(&id).map(|i| i.tid) else {
            return;
        };
        if tid == crate::teb::thread_id() {
            let _ = unsafe { self.invoke(id) };
        } else if let Some(q) = message::queue_of(tid) {
            q.call(move || {
                let _ = unsafe { self.invoke(id) };
            });
        }
    }
}
