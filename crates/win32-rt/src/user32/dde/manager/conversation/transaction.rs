//! DDEML transactions and advise loops. Adapted from Wine 12.0-rc2
//! dlls/user32/dde_client.c, dde_server.c, dde_misc.c and include/ddeml.h.
//! Copyright 1997 Alexandre Julliard and Len White, 1999 Keith Matthews,
//! 2000 Corel, 2001 Eric Pouech and 2003-2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Pending work contains copied bytes, atom references and opaque handles.
//! There is no pointer to a waiting client's stack or to a block it can
//! release after a timeout. Only the owner queue enters a guest callback.

use super::*;
use std::sync::Arc;

const XTYPF_NODATA: u32 = 4;
const XTYPF_ACKREQ: u32 = 8;
const ADVISE_FLAGS: u32 = XTYPF_NODATA | XTYPF_ACKREQ;
const XTYP_ADVDATA: u32 = 0x4010;
const XTYP_ADVREQ: u32 = 0x2022;
const XTYP_ADVSTART: u32 = 0x1030;
const XTYP_ADVSTOP: u32 = 0x8040;
const XTYP_EXECUTE: u32 = 0x4050;
const XTYP_XACT_COMPLETE: u32 = 0x8080;
const XTYP_POKE: u32 = 0x4090;
const XTYP_REQUEST: u32 = 0x20b0;
const DDE_FACK: u32 = 0x8000;
const DDE_FBUSY: u32 = 0x4000;
const DDE_FAPPSTATUS: u32 = 0xff;
const DMLERR_ADVACKTIMEOUT: u32 = 0x4000;
const DMLERR_DATAACKTIMEOUT: u32 = 0x4002;
const DMLERR_EXECACKTIMEOUT: u32 = 0x4005;
const DMLERR_NOTPROCESSED: u32 = 0x4009;
const DMLERR_POKEACKTIMEOUT: u32 = 0x400b;
const DMLERR_POSTMSG_FAILED: u32 = 0x400c;
const DMLERR_UNADVACKTIMEOUT: u32 = 0x4010;
const CBF_FAIL_ADVISES: u32 = 0x4000;
const CBF_FAIL_EXECUTES: u32 = 0x8000;
const CBF_FAIL_POKES: u32 = 0x10000;
const CBF_FAIL_REQUESTS: u32 = 0x20000;
const ST_ADVISE: u32 = 2;
const ST_BLOCKED: u32 = 8;
const ST_BLOCKNEXT: u32 = 0x80;
const EC_ENABLEALL: u32 = 0;
const EC_QUERYWAITING: u32 = 2;
const EC_DISABLE: u32 = ST_BLOCKED;
const EC_ENABLEONE: u32 = ST_BLOCKNEXT;
const TIMEOUT_ASYNC: u32 = u32::MAX;

#[derive(Clone)]
pub(super) struct Link {
    pub item: Name,
    format: u32,
    flags: u32,
    waiting: bool,
    dirty: bool,
}

#[derive(Clone)]
struct Work {
    client: usize,
    server: usize,
    kind: u32,
    item: Option<Name>,
    format: u32,
    body: Option<Arc<Vec<u8>>>,
}

impl Work {
    fn base(&self) -> u32 {
        self.kind & !ADVISE_FLAGS
    }
    fn timeout(&self) -> u32 {
        match self.base() {
            XTYP_EXECUTE => DMLERR_EXECACKTIMEOUT,
            XTYP_POKE => DMLERR_POKEACKTIMEOUT,
            XTYP_ADVSTART => DMLERR_ADVACKTIMEOUT,
            XTYP_ADVSTOP => DMLERR_UNADVACKTIMEOUT,
            _ => DMLERR_DATAACKTIMEOUT,
        }
    }
    fn matches(&self, link: &Link) -> bool {
        (self.item.is_none() || handle(&self.item) == link.item.handle())
            && (self.format == 0 || self.format == link.format)
    }
    fn target(&self) -> usize {
        if self.kind == XTYP_ADVDATA {
            self.client
        } else {
            self.server
        }
    }
    fn filter(&self) -> u32 {
        match self.base() {
            XTYP_ADVSTART | XTYP_ADVSTOP => CBF_FAIL_ADVISES,
            XTYP_EXECUTE => CBF_FAIL_EXECUTES,
            XTYP_POKE => CBF_FAIL_POKES,
            XTYP_REQUEST => CBF_FAIL_REQUESTS,
            _ => 0,
        }
    }
}

#[derive(Clone, Default)]
struct Outcome {
    error: u32,
    status: u32,
    data: Option<Arc<Vec<u8>>>,
}

impl Outcome {
    fn failed(error: u32) -> Self {
        Self {
            error,
            ..Self::default()
        }
    }
    fn from_reply(kind: u32, answer: Result<Answer, u32>) -> Self {
        match answer {
            Err(error) => Self::failed(error),
            Ok(Answer::Data(bytes)) if kind == XTYP_REQUEST => Self {
                data: Some(Arc::new(bytes)),
                ..Self::default()
            },
            Ok(Answer::Value(value)) => {
                let status = match kind {
                    XTYP_ADVSTART if value != 0 => DDE_FACK,
                    XTYP_ADVSTOP => DDE_FACK,
                    XTYP_EXECUTE | XTYP_POKE | XTYP_ADVDATA => {
                        value as u32 & (DDE_FACK | DDE_FBUSY | DDE_FAPPSTATUS)
                    }
                    _ => 0,
                };
                let error = if status & DDE_FBUSY != 0 {
                    DMLERR_BUSY
                } else if status & DDE_FACK == 0 {
                    DMLERR_NOTPROCESSED
                } else {
                    0
                };
                Self {
                    status,
                    error,
                    data: None,
                }
            }
            _ => Self::failed(DMLERR_NOTPROCESSED),
        }
    }
}

struct Pending {
    work: Work,
    signal: Option<message::OwnerSignal>,
    user: usize,
    running: bool,
    outcome: Option<Outcome>,
}

impl Pending {
    fn target(&self) -> usize {
        if self.outcome.is_some() {
            self.work.client
        } else {
            self.work.target()
        }
    }
    fn waiting(&self) -> bool {
        !self.running && (self.outcome.is_none() || self.signal.is_none())
    }
}

#[derive(Default)]
pub(super) struct Transactions {
    next: u32,
    pending: BTreeMap<u32, Pending>,
}

#[derive(Default)]
pub(super) struct Info {
    pub user: usize,
    pub item: usize,
    pub format: u32,
    pub kind: u32,
    pub state: u32,
    pub error: u32,
}

impl Transactions {
    fn insert(&mut self, work: Work, signal: Option<message::OwnerSignal>) -> Option<u32> {
        self.next = self.next.checked_add(1)?;
        if self.next == QID_SYNC {
            return None;
        }
        self.pending.insert(
            self.next,
            Pending {
                work,
                signal,
                user: 0,
                running: false,
                outcome: None,
            },
        );
        Some(self.next)
    }

    pub(super) fn cancel(&mut self, h: usize) -> Vec<message::OwnerSignal> {
        let mut signals = Vec::new();
        self.pending.retain(|_, p| {
            if p.work.client == h || p.work.server == h {
                signals.extend(p.signal.take());
                false
            } else {
                true
            }
        });
        signals
    }

    pub(super) fn visible(&self, h: usize, name: usize) -> bool {
        self.pending
            .values()
            .any(|p| (p.work.client == h || p.work.server == h) && handle(&p.work.item) == name)
    }

    pub(super) fn set_user(&mut self, h: usize, id: u32, user: usize) -> bool {
        let Some(p) = self
            .pending
            .get_mut(&id)
            .filter(|p| p.work.client == h && p.signal.is_none() && p.work.kind != XTYP_ADVDATA)
        else {
            return false;
        };
        p.user = user;
        true
    }

    pub(super) fn info(&self, h: usize, e: &Endpoint, id: u32) -> Option<Info> {
        let mut info = Info {
            user: e.user,
            state: if e.connected() { 2 } else { 0 },
            ..Info::default()
        };
        let p = if id == QID_SYNC {
            let Some(active) = self.pending.values().rev().find(|p| {
                p.signal.is_some() && (p.work.client == h || (p.work.server == h && p.running))
            }) else {
                return Some(info);
            };
            active
        } else {
            let p = self.pending.get(&id).filter(|p| {
                p.work.client == h && p.signal.is_none() && p.work.kind != XTYP_ADVDATA
            })?;
            info.user = p.user;
            p
        };
        let complete = p.outcome.is_some();
        info.kind = p.work.kind;
        info.format = p.work.format;
        info.item = handle(&p.work.item);
        info.error = p.outcome.as_ref().map_or(0, |r| r.error);
        info.state = match p.work.base() {
            XTYP_REQUEST => {
                if complete {
                    6
                } else {
                    5
                }
            }
            XTYP_POKE => {
                if complete {
                    8
                } else {
                    7
                }
            }
            XTYP_EXECUTE => {
                if complete {
                    10
                } else {
                    9
                }
            }
            XTYP_ADVSTART => {
                if complete {
                    13
                } else {
                    11
                }
            }
            XTYP_ADVSTOP => {
                if complete {
                    14
                } else {
                    12
                }
            }
            _ => info.state,
        };
        Some(info)
    }
}

fn queue(id: u32, tid: u32) -> bool {
    let Some(q) = message::queue_of(tid) else {
        return false;
    };
    q.call(move || unsafe { dispatch(id) });
    true
}

fn update_links(hub: &mut Hub, work: &Work) {
    let Some(client) = hub.endpoints.get_mut(&work.client) else {
        return;
    };
    match work.base() {
        XTYP_ADVSTART => {
            let Some(item) = work.item.clone() else {
                return;
            };
            if let Some(link) = client.links.iter_mut().find(|link| work.matches(link)) {
                link.flags = work.kind & ADVISE_FLAGS;
                link.waiting &= link.flags & XTYPF_ACKREQ != 0;
            } else {
                client.links.push(Link {
                    item,
                    format: work.format,
                    flags: work.kind & ADVISE_FLAGS,
                    waiting: false,
                    dirty: false,
                });
            }
        }
        XTYP_ADVSTOP => client.links.retain(|link| !work.matches(link)),
        _ => return,
    }
    let advising = !client.links.is_empty();
    for h in [work.client, work.server] {
        if let Some(e) = hub.endpoints.get_mut(&h) {
            if advising {
                e.status |= ST_ADVISE;
            } else {
                e.status &= !ST_ADVISE;
            }
        }
    }
}

unsafe fn dispatch(id: u32) {
    let (work, target, e, completion, filtered) = {
        let mut s = store();
        let Some(p) = s.hub.transactions.pending.get(&id).filter(|p| p.waiting()) else {
            return;
        };
        let target = p.target();
        let work = p.work.clone();
        let completion = p.outcome.clone();
        let Some(e) = s.hub.endpoints.get(&target).cloned() else {
            return;
        };
        if !s.owned(e.owner) || !e.connected() || e.status & ST_BLOCKED != 0 {
            return;
        }
        let filtered = completion.is_none() && s.instances[&e.owner].flags & work.filter() != 0;
        if e.status & ST_BLOCKNEXT != 0 {
            s.hub.endpoints.get_mut(&target).unwrap().status =
                (e.status & !ST_BLOCKNEXT) | ST_BLOCKED;
        }
        s.hub.transactions.pending.get_mut(&id).unwrap().running = true;
        (work, target, e, completion, filtered)
    };
    let mut event = Event {
        kind: work.kind,
        conv: target,
        format: work.format,
        first: Some(e.topic.clone()),
        second: work.item.clone(),
        body: work.body.clone(),
        ..Event::default()
    };
    if let Some(result) = &completion {
        event.kind = XTYP_XACT_COMPLETE;
        event.body = result.data.clone();
        event.token = usize::from(result.error == 0);
        event.arg1 = id as usize;
        event.arg2 = result.status as usize;
    }
    let answer = if filtered {
        Err(DMLERR_NOTPROCESSED)
    } else {
        event.invoke(e.owner)
    };
    let mut s = store();
    let Some(p) = s.hub.transactions.pending.get_mut(&id) else {
        return;
    };
    p.running = false;
    if matches!(answer, Ok(Answer::Value(usize::MAX))) {
        if let Some(v) = s.hub.endpoints.get_mut(&target) {
            v.status |= ST_BLOCKED;
        }
        return;
    }
    if completion.is_some() {
        s.hub.transactions.pending.remove(&id);
        return;
    }
    if work.kind == XTYP_ADVDATA {
        s.hub.transactions.pending.remove(&id);
        let repeat = s
            .hub
            .endpoints
            .get_mut(&work.client)
            .and_then(|v| v.links.iter_mut().find(|l| work.matches(l)))
            .is_some_and(|link| {
                link.waiting = false;
                std::mem::take(&mut link.dirty)
            });
        let owner = s.hub.endpoints.get(&work.server).map(|v| v.owner);
        let tid = owner.and_then(|id| s.instances.get(&id).map(|v| v.tid));
        drop(s);
        if repeat {
            if let Some(q) = tid.and_then(message::queue_of) {
                q.call(move || unsafe {
                    post_link(work.client, handle(&work.item), work.format, 0xffff);
                });
            }
        }
        return;
    }
    let result = Outcome::from_reply(work.base(), answer);
    if result.error == 0 {
        update_links(&mut s.hub, &work);
    }
    let p = s.hub.transactions.pending.get_mut(&id).unwrap();
    p.outcome = Some(result);
    if let Some(signal) = p.signal.clone() {
        drop(s);
        signal.notify();
    } else {
        let tid = s
            .hub
            .endpoints
            .get(&work.client)
            .and_then(|v| s.instances.get(&v.owner))
            .map(|i| i.tid);
        drop(s);
        if !tid.is_some_and(|tid| queue(id, tid)) {
            store().hub.transactions.pending.remove(&id);
        }
    }
}

thread_local! {
    static SYNCHRONOUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct SyncGuard;
impl Drop for SyncGuard {
    fn drop(&mut self) {
        SYNCHRONOUS.with(|v| v.set(false));
    }
}

fn convert_execute(bytes: Vec<u8>, client_wide: bool, server_wide: bool) -> Result<Vec<u8>, u32> {
    if client_wide == server_wide {
        return Ok(bytes);
    }
    if client_wide {
        if bytes.len() % 2 != 0 {
            return Err(DMLERR_INVALIDPARAMETER);
        }
        let units = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]));
        let mut converted = Vec::new();
        for ch in char::decode_utf16(units) {
            let ch = ch.map_err(|_| DMLERR_INVALIDPARAMETER)?;
            if converted.len() + ch.len_utf8() > MAX_OBJECT as usize {
                return Err(DMLERR_LOW_MEMORY);
            }
            converted.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
        }
        Ok(converted)
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|_| DMLERR_INVALIDPARAMETER)?;
        let len = text.encode_utf16().count() * 2;
        if len > MAX_OBJECT as usize {
            return Err(DMLERR_LOW_MEMORY);
        }
        let mut converted = Vec::new();
        converted
            .try_reserve_exact(len)
            .map_err(|_| DMLERR_LOW_MEMORY)?;
        for w in text.encode_utf16() {
            converted.extend_from_slice(&w.to_le_bytes());
        }
        Ok(converted)
    }
}

unsafe fn payload(
    id: u32,
    src: *const u8,
    count: u32,
    kind: u32,
    format: u32,
    client_wide: bool,
    server_wide: bool,
) -> Result<Option<Arc<Vec<u8>>>, u32> {
    if !matches!(kind, XTYP_POKE | XTYP_EXECUTE) {
        return Ok(None);
    }
    let bytes = if count == u32::MAX {
        callback::take_data(
            id,
            src as usize,
            (kind == XTYP_POKE).then_some(format),
            true,
        )?
    } else {
        if count > MAX_OBJECT {
            return Err(DMLERR_LOW_MEMORY);
        }
        if src.is_null() || (count != 0 && !guest::valid(src as usize, count as usize, false)) {
            return Err(DMLERR_MEMORY_ERROR);
        }
        let mut value = Vec::new();
        value
            .try_reserve_exact(count as usize)
            .map_err(|_| DMLERR_LOW_MEMORY)?;
        if count != 0 {
            value.extend_from_slice(std::slice::from_raw_parts(src, count as usize));
        }
        value
    };
    let bytes = if kind == XTYP_EXECUTE {
        convert_execute(bytes, client_wide, server_wide)?
    } else {
        bytes
    };
    Ok(Some(Arc::new(bytes)))
}

pub unsafe extern "win64" fn DdeClientTransaction(
    src: *const u8,
    count: u32,
    h: usize,
    item: usize,
    format: u32,
    kind: u32,
    timeout: u32,
    result: *mut u32,
) -> usize {
    let (client, tid, item, client_wide, server_wide) = {
        let mut s = store();
        let Some(client) = s.endpoint(h) else {
            return 0;
        };
        if !client.client() || (!result.is_null() && !guest::valid(result as usize, 4, true)) {
            s.fail(client.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        if !client.connected() {
            s.fail(client.owner, DMLERR_SERVER_DIED);
            return 0;
        }
        let Some(server) = s
            .hub
            .endpoints
            .get(&client.partner)
            .and_then(|v| s.instances.get(&v.owner))
            .filter(|i| !i.closing)
        else {
            s.fail(client.owner, DMLERR_SERVER_DIED);
            return 0;
        };
        let (tid, client_wide, server_wide) = (
            server.tid,
            s.instances[&client.owner].unicode,
            server.unicode,
        );
        if !(matches!(kind, XTYP_EXECUTE | XTYP_REQUEST | XTYP_POKE | XTYP_ADVSTOP)
            || kind & !ADVISE_FLAGS == XTYP_ADVSTART)
        {
            s.fail(client.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        let key = if kind == XTYP_EXECUTE || (kind == XTYP_ADVSTOP && item == 0) {
            None
        } else if s.can_use(client.owner, item) {
            let Some(name) = Name::retain(item) else {
                s.fail(client.owner, DMLERR_INVALIDPARAMETER);
                return 0;
            };
            Some(name)
        } else {
            s.fail(client.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        };
        if kind != XTYP_EXECUTE
            && (format > u16::MAX as u32 || (format == 0 && kind != XTYP_ADVSTOP))
        {
            s.fail(client.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        (client, tid, key, client_wide, server_wide)
    };
    let asynchronous = timeout == TIMEOUT_ASYNC;
    let _sync = if asynchronous {
        None
    } else {
        if SYNCHRONOUS.with(|v| v.replace(true)) {
            store().fail(client.owner, DMLERR_REENTRANCY);
            return 0;
        }
        Some(SyncGuard)
    };
    let format = if kind == XTYP_EXECUTE { 0 } else { format };
    let body = match payload(
        client.owner,
        src,
        count,
        kind,
        format,
        client_wide,
        server_wide,
    ) {
        Ok(body) => body,
        Err(e) => {
            store().fail(client.owner, e);
            return 0;
        }
    };
    let work = Work {
        client: h,
        server: client.partner,
        kind,
        item,
        format,
        body,
    };
    let timeout_error = work.timeout();
    let signal = (!asynchronous).then(message::OwnerSignal::new);
    let id = {
        let mut s = store();
        if !s.hub.endpoints.get(&h).is_some_and(Endpoint::connected) {
            s.fail(client.owner, DMLERR_SERVER_DIED);
            return 0;
        }
        let Some(id) = s.hub.transactions.insert(work, signal.clone()) else {
            s.fail(client.owner, DMLERR_LOW_MEMORY);
            return 0;
        };
        id
    };
    if !asynchronous && tid == crate::teb::thread_id() {
        dispatch(id);
    } else if !queue(id, tid) {
        let mut s = store();
        s.hub.transactions.pending.remove(&id);
        s.fail(client.owner, DMLERR_POSTMSG_FAILED);
        return 0;
    }
    let Some(signal) = signal else {
        if !result.is_null() {
            result.write_unaligned(id);
        }
        return 1;
    };
    let completed = signal.wait(tid, timeout);
    let outcome = {
        let mut s = store();
        let Some(p) = s.hub.transactions.pending.remove(&id) else {
            s.fail(client.owner, DMLERR_SERVER_DIED);
            return 0;
        };
        let Some(r) = p.outcome else {
            s.fail(
                client.owner,
                if completed {
                    DMLERR_SERVER_DIED
                } else {
                    timeout_error
                },
            );
            return 0;
        };
        r
    };
    if !result.is_null() {
        if !guest::valid(result as usize, 4, true) {
            store().fail(client.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        result.write_unaligned(outcome.status);
    }
    if outcome.error != 0 {
        store().fail(client.owner, outcome.error);
        return 0;
    }
    let Some(bytes) = outcome.data else { return 1 };
    let handle = DdeCreateDataHandle(
        client.owner,
        bytes.as_ptr(),
        bytes.len() as u32,
        0,
        0,
        format,
        0,
    );
    if let Some(d) = store().data.get_mut(&handle) {
        d.read_only = true;
    }
    handle
}

pub unsafe extern "win64" fn DdeAbandonTransaction(id: u32, h: usize, xid: u32) -> BOOL {
    let mut s = store();
    if s.instance(id).is_none() {
        return FALSE;
    }
    if h != 0
        && !s
            .hub
            .endpoints
            .get(&h)
            .is_some_and(|e| e.owner == id && e.client())
    {
        s.fail(id, DMLERR_INVALIDPARAMETER);
        return FALSE;
    }
    let conversations = s
        .hub
        .endpoints
        .iter()
        .filter_map(|(&key, e)| {
            (e.owner == id && e.client() && (h == 0 || key == h)).then_some(key)
        })
        .collect::<HashSet<_>>();
    let mut found = false;
    s.hub.transactions.pending.retain(|&key, p| {
        let remove = (xid == 0 || key == xid)
            && p.signal.is_none()
            && p.work.kind != XTYP_ADVDATA
            && conversations.contains(&p.work.client)
            && !(p.outcome.is_some() && p.running);
        found |= remove;
        !remove
    });
    if !found && xid != 0 {
        s.fail(id, DMLERR_UNFOUND_QUEUE_ID);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn DdeEnableCallback(id: u32, h: usize, command: u32) -> BOOL {
    let waiting = {
        let mut s = store();
        if s.instance(id).is_none() {
            return FALSE;
        }
        if !matches!(
            command,
            EC_ENABLEALL | EC_ENABLEONE | EC_DISABLE | EC_QUERYWAITING
        ) || (h != 0 && !s.hub.endpoints.get(&h).is_some_and(|e| e.owner == id))
        {
            s.fail(id, DMLERR_INVALIDPARAMETER);
            return FALSE;
        }
        let mut targets = HashSet::new();
        for (&key, e) in s.hub.endpoints.iter_mut() {
            if e.owner == id && (h == 0 || key == h) {
                targets.insert(key);
                if command != EC_QUERYWAITING {
                    e.status = (e.status & !(ST_BLOCKED | ST_BLOCKNEXT)) | command;
                }
            }
        }
        if command == EC_DISABLE {
            return TRUE;
        }
        let ids = s
            .hub
            .transactions
            .pending
            .iter()
            .filter_map(|(&key, p)| (p.waiting() && targets.contains(&p.target())).then_some(key))
            .collect::<Vec<_>>();
        if command == EC_QUERYWAITING {
            return (!ids.is_empty()) as BOOL;
        }
        ids
    };
    for xid in waiting {
        dispatch(xid);
    }
    TRUE
}

fn clear_wait(h: usize, item: usize, format: u32) {
    let mut s = store();
    if let Some(link) = s.hub.endpoints.get_mut(&h).and_then(|v| {
        v.links
            .iter_mut()
            .find(|l| l.item.handle() == item && l.format == format)
    }) {
        link.waiting = false;
        link.dirty = false;
    }
}

unsafe fn post_link(h: usize, item: usize, format: u32, left: usize) -> bool {
    let (server, client, link, tid) = {
        let mut s = store();
        let Some(client) = s
            .hub
            .endpoints
            .get(&h)
            .filter(|v| v.client() && v.connected())
            .cloned()
        else {
            return false;
        };
        let Some(server) = s.hub.endpoints.get(&client.partner).cloned() else {
            return false;
        };
        if !s.owned(server.owner) {
            return false;
        }
        let tid = s.instances[&client.owner].tid;
        let Some(link) = s
            .hub
            .endpoints
            .get_mut(&h)
            .unwrap()
            .links
            .iter_mut()
            .find(|l| l.item.handle() == item && l.format == format)
        else {
            return false;
        };
        if link.waiting {
            // ACKREQ coalesces changes until the delivery is answered.
            link.dirty = true;
            return true;
        }
        link.waiting = link.flags & XTYPF_ACKREQ != 0;
        (server, client, link.clone(), tid)
    };
    let body = if link.flags & XTYPF_NODATA == 0 {
        let event = Event {
            kind: XTYP_ADVREQ,
            conv: client.partner,
            format,
            first: Some(client.topic.clone()),
            second: Some(link.item.clone()),
            arg1: left,
            ..Event::default()
        };
        match event.invoke(server.owner) {
            Ok(Answer::Data(bytes)) => Some(Arc::new(bytes)),
            Ok(Answer::Value(_)) => {
                // A null response asks DDEML to skip this link.
                clear_wait(h, item, format);
                return true;
            }
            Err(_) => {
                clear_wait(h, item, format);
                return false;
            }
        }
    } else {
        None
    };
    let work = Work {
        client: h,
        server: client.partner,
        kind: XTYP_ADVDATA,
        item: Some(link.item),
        format,
        body,
    };
    let pending = {
        let mut s = store();
        if !s
            .hub
            .endpoints
            .get(&h)
            .is_some_and(|e| e.connected() && e.links.iter().any(|l| work.matches(l)))
        {
            return false;
        }
        s.hub.transactions.insert(work, None)
    };
    if let Some(id) = pending {
        if queue(id, tid) {
            return true;
        }
        store().hub.transactions.pending.remove(&id);
    }
    clear_wait(h, item, format);
    false
}

pub unsafe extern "win64" fn DdePostAdvise(id: u32, topic: usize, item: usize) -> BOOL {
    let links = {
        let mut s = store();
        let Some(i) = s.instance(id) else {
            return FALSE;
        };
        if i.closing || client_only(i.flags) {
            i.error = DMLERR_DLL_USAGE;
            return FALSE;
        }
        if (topic != 0 && !s.can_use(id, topic)) || (item != 0 && !s.can_use(id, item)) {
            s.fail(id, DMLERR_INVALIDPARAMETER);
            return FALSE;
        }
        let mut links = Vec::new();
        for (&h, v) in &s.hub.endpoints {
            if !v.client()
                || !v.connected()
                || (topic != 0 && v.topic.handle() != topic)
                || !s
                    .hub
                    .endpoints
                    .get(&v.partner)
                    .is_some_and(|server| server.owner == id)
            {
                continue;
            }
            for link in &v.links {
                if item == 0 || item == link.item.handle() {
                    links.push((
                        h,
                        (v.topic.handle(), link.item.handle(), link.format),
                        link.flags,
                    ));
                }
            }
        }
        links
    };
    let mut counts = HashMap::<_, usize>::new();
    for &(_, key, flags) in &links {
        if flags & XTYPF_NODATA == 0 {
            *counts.entry(key).or_default() += 1;
        }
    }
    let mut success = true;
    for (h, key, flags) in links {
        let left = if flags & XTYPF_NODATA != 0 {
            0
        } else {
            let n = counts.get_mut(&key).unwrap();
            *n -= 1;
            (*n).min(0xfffe)
        };
        success &= post_link(h, key.1, key.2, left);
    }
    if !success {
        store().fail(id, DMLERR_POSTMSG_FAILED);
    }
    success as BOOL
}

pub unsafe extern "win64" fn DdeReconnect(h: usize) -> usize {
    let previous = {
        let mut s = store();
        let Some(e) = s.endpoint(h) else { return 0 };
        if !e.client() || e.connected() || e.status & ST_TERMINATED == 0 {
            s.fail(e.owner, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        e
    };
    let query = Query {
        client: previous.owner,
        service: previous
            .requested
            .clone()
            .or_else(|| Some(previous.service.clone())),
        topic: Some(previous.topic.clone()),
        context: previous.context,
        identity: crate::user32::dde::quality::from_context(previous.context),
    };
    let Some(new_handle) = query.connect(0) else {
        return 0;
    };
    {
        let mut s = store();
        let in_list = if let Some(list) = s.hub.lists.get_mut(&previous.list) {
            list.handles.push(new_handle);
            true
        } else {
            false
        };
        let Some(e) = s.hub.endpoints.get_mut(&new_handle) else {
            return 0;
        };
        e.user = previous.user;
        if in_list {
            e.list = previous.list;
            e.status |= ST_INLIST;
        }
    }
    // The old endpoint retains its HSZs until all attempts finish. Each
    // server is free to decline reestablishment of an individual loop.
    for link in &previous.links {
        DdeClientTransaction(
            std::ptr::null(),
            0,
            new_handle,
            link.item.handle(),
            link.format,
            XTYP_ADVSTART | link.flags,
            5000,
            null_mut(),
        );
    }
    let mut s = store();
    s.hub.remove(h);
    if s.hub
        .endpoints
        .get(&new_handle)
        .is_some_and(Endpoint::connected)
    {
        new_handle
    } else {
        0
    }
}

#[cfg(test)]
impl Transactions {
    pub(super) fn no_pending_requests(&self) -> bool {
        self.pending.is_empty()
    }
}
