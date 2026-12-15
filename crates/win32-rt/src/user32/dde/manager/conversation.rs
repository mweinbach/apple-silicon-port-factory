//! In-process DDEML service discovery and conversations. Derived from Wine
//! 12.0-rc2 dlls/user32/dde_server.c, dde_client.c, dde_misc.c and ddeml.h.
//! Copyright 1997 Alexandre Julliard and Len White, 1999 Keith Matthews,
//! 2000 Corel, 2001 Eric Pouech, 2003-2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A Win32 thread owns its DDEML instance, hidden message window and callbacks.
//! Client/server conversation handles are distinct, opaque tokens. The partner
//! may live on another guest thread. No host service, desktop or network is used.

use super::*;
use crate::user32::{class, window, WNDPROC_HANDLE_DEF_WINDOW_A, WNDPROC_HANDLE_DEF_WINDOW_W};
use std::collections::{BTreeMap, HashSet};
use std::mem::size_of;

mod callback;
pub(in crate::user32::dde) mod transaction;
use callback::{handle, Answer, Event, Name};

const DNS_REGISTER: u32 = 1;
const DNS_UNREGISTER: u32 = 2;
const DNS_FILTERON: u32 = 4;
const DNS_FILTEROFF: u32 = 8;
const CBF_FAIL_SELFCONNECTIONS: u32 = 0x1000;
const CBF_FAIL_CONNECTIONS: u32 = 0x2000;
const CBF_SKIP_CONNECT_CONFIRMS: u32 = 0x40000;
const CBF_SKIP_REGISTRATIONS: u32 = 0x80000;
const CBF_SKIP_UNREGISTRATIONS: u32 = 0x100000;
const CBF_SKIP_DISCONNECTS: u32 = 0x200000;
const DMLERR_NO_CONV_ESTABLISHED: u32 = 0x400a;
pub(super) const DMLERR_REENTRANCY: u32 = 0x400d;
const DMLERR_SERVER_DIED: u32 = 0x400e;
const DMLERR_UNFOUND_QUEUE_ID: u32 = 0x4011;
const XTYP_CONNECT: u32 = 0x1062;
const XTYP_CONNECT_CONFIRM: u32 = 0x8072;
const XTYP_REGISTER: u32 = 0x80a2;
const XTYP_DISCONNECT: u32 = 0x80c2;
const XTYP_UNREGISTER: u32 = 0x80d2;
const XTYP_WILDCONNECT: u32 = 0x20e2;
const XTYP_MONITOR: u32 = 0x80f2;
const ST_CONNECTED: u32 = 1;
const ST_ISLOCAL: u32 = 4;
const ST_CLIENT: u32 = 0x10;
const ST_TERMINATED: u32 = 0x20;
const ST_INLIST: u32 = 0x40;
const ST_ISSELF: u32 = 0x100;
const QID_SYNC: u32 = u32::MAX;
const CONVINFO_SIZE: usize = 144;

// 6 DWORDs followed by the 12-byte SECURITY_QUALITY_OF_SERVICE. These
// fields are conveyed to the callback, never used to grant host access.
type Context = [u32; 9];

#[derive(Clone)]
struct Service {
    owner: u32,
    name: Name,
    alias: Name,
}

#[derive(Clone)]
struct Endpoint {
    owner: u32,
    partner: usize,
    service: Name,
    requested: Option<Name>,
    topic: Name,
    context: Context,
    identity: Result<crate::advapi32::DdeIdentity, u32>,
    status: u32,
    user: usize,
    list: usize,
    links: Vec<transaction::Link>,
}

impl Endpoint {
    fn client(&self) -> bool {
        self.status & ST_CLIENT != 0
    }
    fn connected(&self) -> bool {
        self.status & ST_CONNECTED != 0
    }
    fn matches(&self, service: usize, topic: usize) -> bool {
        (service == 0 || self.service.handle() == service || handle(&self.requested) == service)
            && (topic == 0 || self.topic.handle() == topic)
    }
}

struct List {
    owner: u32,
    handles: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Hub {
    next: u32,
    transactions: transaction::Transactions,
    services: Vec<Service>,
    endpoints: BTreeMap<usize, Endpoint>,
    lists: HashMap<usize, List>,
}

impl Hub {
    fn token(&mut self) -> Option<usize> {
        self.next = self.next.checked_add(1)?;
        // Keep conversation handles outside the local atom and HWND ranges.
        Some(0x4d00_0000 + 4 * self.next as usize)
    }

    pub(super) fn visible(&self, id: u32, name: usize) -> bool {
        self.endpoints.iter().any(|(&h, e)| {
            e.owner == id
                && (e.matches(name, 0)
                    || e.topic.handle() == name
                    || e.links.iter().any(|link| link.item.handle() == name)
                    || self.transactions.visible(h, name))
        })
    }
}

impl Store {
    fn endpoint(&mut self, h: usize) -> Option<Endpoint> {
        let endpoint = self.hub.endpoints.get(&h).cloned();
        if !endpoint.as_ref().is_some_and(|e| self.owned(e.owner)) {
            self.fail(0, DMLERR_INVALIDPARAMETER);
            return None;
        }
        endpoint
    }

    pub(super) fn can_use(&self, id: u32, h: usize) -> bool {
        let Ok(atom) = u16::try_from(h) else {
            return false;
        };
        h != 0
            && self.instances.get(&id).is_some_and(|i| {
                i.strings.contains_key(&atom)
                    || i.borrowed.contains_key(&atom)
                    || self.hub.visible(id, h)
            })
    }
}

/// A hidden window gives CONVINFO a live, correctly encoded HWND on the
/// owning thread. Callback dispatch itself uses the private queue, so no
/// posted guest LPARAM can be mistaken for a native callback or pointer.
pub(super) fn event_window(unicode: bool) -> Option<usize> {
    let (name, wndproc) = if unicode {
        ("DdeMLEventW", WNDPROC_HANDLE_DEF_WINDOW_W)
    } else {
        ("DdeMLEventA", WNDPROC_HANDLE_DEF_WINDOW_A)
    };
    let key = class::ClassName::Name(name.into());
    if class::find(&key).is_none() {
        let _ = class::register(class::ClassDesc {
            name: name.into(),
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            icon_sm: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            unicode,
        });
    }
    let cls = class::find(&key)?;
    if cls.unicode != unicode || cls.wndproc.load(std::sync::atomic::Ordering::Acquire) != wndproc {
        return None;
    }
    let hwnd = window::create_virtual_dialog_hwnd(name, "", 0, wndproc);
    window::get(hwnd)?.data().message_only = true;
    Some(hwnd)
}

pub(crate) fn monitor_error(targets: Vec<u32>, payload: [u8; 24]) -> u32 {
    if targets.is_empty() {
        return 0;
    }
    let event = Event {
        kind: XTYP_MONITOR,
        body: Some(std::sync::Arc::new(payload.to_vec())),
        arg2: MF_ERRORS as usize,
        ..Event::default()
    };
    for id in targets {
        match event.clone().call(id) {
            // An earlier callback can unregister a later target.
            Ok(_) | Err(DMLERR_SERVER_DIED) => (),
            Err(error) => return error,
        }
    }
    0
}

fn broadcast(service: &Service, kind: u32) {
    let mut targets = store().instances.keys().copied().collect::<Vec<_>>();
    targets.sort_unstable();
    for id in targets {
        Event {
            kind,
            first: Some(service.name.clone()),
            second: Some(service.alias.clone()),
            ..Event::default()
        }
        .notify(id);
    }
}

fn unregister(owner: u32, name: usize) {
    let removed = {
        let mut s = store();
        let mut removed = Vec::new();
        s.hub.services.retain(|service| {
            if service.owner == owner && (name == 0 || name == service.name.handle()) {
                removed.push(service.clone());
                false
            } else {
                true
            }
        });
        removed
    };
    for service in removed {
        broadcast(&service, XTYP_UNREGISTER);
    }
}

pub unsafe extern "win64" fn DdeNameService(
    id: u32,
    name: usize,
    reserved: usize,
    command: u32,
) -> usize {
    let operation = command & (DNS_REGISTER | DNS_UNREGISTER);
    let filter = command & (DNS_FILTERON | DNS_FILTEROFF);
    let mut s = store();
    let Some(i) = s.instance(id) else { return 0 };
    if reserved != 0
        || command == 0
        || command & !15 != 0
        || operation == 3
        || filter == 12
        || (operation == DNS_REGISTER && name == 0)
    {
        i.error = DMLERR_INVALIDPARAMETER;
        return 0;
    }
    if client_only(i.flags) || i.closing {
        i.error = DMLERR_DLL_USAGE;
        return 0;
    }
    if name != 0 && !s.can_use(id, name) {
        s.fail(id, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    let mut registered = None;
    if operation == DNS_REGISTER {
        if s.hub
            .services
            .iter()
            .any(|v| v.owner == id && v.name.handle() == name)
        {
            s.fail(id, DMLERR_DLL_USAGE);
            return 0;
        }
        let Some(base) = Name::retain(name) else {
            s.fail(id, DMLERR_INVALIDPARAMETER);
            return 0;
        };
        // Instance-specific names retain Wine's fixed-width Win64 suffix.
        // Different DDEML instances in this process must be distinguishable.
        let mut text = atom_name(name).unwrap();
        text.pop();
        let suffix =
            crate::strings::to_wide_z(&format!("(0x{:016x})", ((id as u64) << 16) | name as u64));
        text.truncate(256 - suffix.len());
        if text.last().is_some_and(|c| (0xd800..=0xdbff).contains(c)) {
            text.pop();
        }
        text.extend(suffix);
        let Some(alias) = Name::new(&text) else {
            s.fail(id, DMLERR_LOW_MEMORY);
            return 0;
        };
        let service = Service {
            owner: id,
            name: base,
            alias,
        };
        s.hub.services.push(service.clone());
        registered = Some(service);
    }
    let i = s.instances.get_mut(&id).unwrap();
    if filter == DNS_FILTERON {
        i.flags |= APPCMD_FILTERINITS;
    } else if filter == DNS_FILTEROFF {
        i.flags &= !APPCMD_FILTERINITS;
    }
    drop(s);
    if operation == DNS_UNREGISTER {
        unregister(id, name);
    } else if let Some(service) = registered {
        broadcast(&service, XTYP_REGISTER);
    }
    1
}

#[derive(Clone)]
struct Query {
    client: u32,
    service: Option<Name>,
    topic: Option<Name>,
    context: Context,
    identity: Result<crate::advapi32::DdeIdentity, u32>,
}

impl Query {
    unsafe fn parse(id: u32, service: usize, topic: usize, ctx: *const u32) -> Option<Self> {
        let mut s = store();
        let i = s.instance(id)?;
        if i.closing || i.flags & APPCLASS_MONITOR != 0 {
            i.error = DMLERR_DLL_USAGE;
            return None;
        }
        let mut context = [0u32; 9];
        context[0] = size_of::<Context>() as u32;
        context[3] = if i.unicode { CP_WINUNICODE } else { CP_WINANSI } as u32;
        if !ctx.is_null() {
            if !guest::valid(ctx as usize, 4, false)
                || !matches!(ctx.read_unaligned(), 24 | 36)
                || !guest::valid(ctx as usize, ctx.read_unaligned() as usize, false)
            {
                i.error = DMLERR_INVALIDPARAMETER;
                return None;
            }
            let len = ctx.read_unaligned() as usize;
            std::ptr::copy_nonoverlapping(ctx.cast::<u8>(), context.as_mut_ptr().cast::<u8>(), len);
        }
        let mut retain = |h| {
            if h == 0 {
                return Some(None);
            }
            if s.can_use(id, h) {
                if let Some(value) = Name::retain(h) {
                    return Some(Some(value));
                }
            }
            s.fail(id, DMLERR_INVALIDPARAMETER);
            None
        };
        Some(Self {
            client: id,
            service: retain(service)?,
            topic: retain(topic)?,
            context,
            identity: crate::user32::dde::quality::from_context(context),
        })
    }

    fn targets(&self) -> Vec<(u32, Option<Name>)> {
        let s = store();
        let requested = handle(&self.service);
        let specific = s
            .hub
            .services
            .iter()
            .find(|v| v.alias.handle() == requested);
        let mut targets = Vec::new();
        for (&id, i) in &s.instances {
            if i.closing
                || client_only(i.flags)
                || i.flags & CBF_FAIL_CONNECTIONS != 0
                || (id == self.client && i.flags & CBF_FAIL_SELFCONNECTIONS != 0)
            {
                continue;
            }
            if let Some(v) = specific {
                if id == v.owner {
                    targets.push((id, Some(v.name.clone())));
                }
                continue;
            }
            if i.flags & APPCMD_FILTERINITS == 0
                || s.hub
                    .services
                    .iter()
                    .any(|v| v.owner == id && (requested == 0 || v.name.handle() == requested))
            {
                targets.push((id, self.service.clone()));
            }
        }
        targets.sort_by_key(|(id, _)| *id);
        targets
    }

    fn negotiate(&self, server: u32, service: Option<Name>) -> Vec<(Name, Name)> {
        let wildcard = service.is_none() || self.topic.is_none();
        let event = Event {
            kind: if wildcard {
                XTYP_WILDCONNECT
            } else {
                XTYP_CONNECT
            },
            first: self.topic.clone(),
            second: service.clone(),
            context: Some(self.context),
            arg2: usize::from(server == self.client),
            ..Event::default()
        };
        let Ok(answer) = event.call(server) else {
            return Vec::new();
        };
        if let (Some(name), Some(topic)) = (&service, &self.topic) {
            return if matches!(answer, Answer::Value(v) if v != 0 && v != usize::MAX) {
                vec![(name.clone(), topic.clone())]
            } else {
                Vec::new()
            };
        }
        let Answer::Data(data) = answer else {
            return Vec::new();
        };
        // The server must terminate HSZPAIR[] by a zero pair. Walk only
        // complete Win64 pairs within the returned data handle.
        let mut seen = HashSet::new();
        let mut pairs = Vec::new();
        let s = store();
        for chunk in data.chunks_exact(16) {
            let name = usize::from_le_bytes(chunk[0..8].try_into().unwrap());
            let topic = usize::from_le_bytes(chunk[8..16].try_into().unwrap());
            if name == 0 && topic == 0 {
                return pairs;
            }
            if pairs.len() >= 4096 || !s.can_use(server, name) || !s.can_use(server, topic) {
                return Vec::new();
            }
            if service.as_ref().is_some_and(|v| v.handle() != name)
                || self.topic.as_ref().is_some_and(|v| v.handle() != topic)
                || !seen.insert((name, topic))
            {
                continue;
            }
            unsafe {
                if let (Some(a), Some(b)) = (Name::retain(name), Name::retain(topic)) {
                    pairs.push((a, b));
                }
            }
        }
        Vec::new()
    }

    fn establish(&self, server: u32, service: Name, topic: Name, list: usize) -> Option<usize> {
        let handles = {
            let mut s = store();
            if s.instances.get(&self.client)?.closing || s.instances.get(&server)?.closing {
                return None;
            }
            if list != 0 {
                let members = &s.hub.lists.get(&list)?.handles;
                if members
                    .iter()
                    .filter_map(|h| s.hub.endpoints.get(h))
                    .any(|e| {
                        e.connected()
                            && e.matches(service.handle(), topic.handle())
                            && s.hub
                                .endpoints
                                .get(&e.partner)
                                .is_some_and(|v| v.owner == server)
                    })
                {
                    return None;
                }
            }
            let client_handle = s.hub.token()?;
            let server_handle = s.hub.token()?;
            let status =
                ST_CONNECTED | ST_ISLOCAL | if self.client == server { ST_ISSELF } else { 0 };
            let server_side = Endpoint {
                owner: server,
                partner: client_handle,
                service: service.clone(),
                requested: self.service.clone(),
                topic: topic.clone(),
                context: self.context,
                identity: self.identity.clone(),
                status,
                user: 0,
                list: 0,
                links: Vec::new(),
            };
            let client_side = Endpoint {
                owner: self.client,
                partner: server_handle,
                status: status | ST_CLIENT | if list != 0 { ST_INLIST } else { 0 },
                list,
                ..server_side.clone()
            };
            s.hub.endpoints.insert(client_handle, client_side);
            s.hub.endpoints.insert(server_handle, server_side);
            crate::user32::meter::acquired(2);
            if let Some(v) = s.hub.lists.get_mut(&list) {
                v.handles.push(client_handle);
            }
            (client_handle, server_handle)
        };
        let event = Event {
            kind: XTYP_CONNECT_CONFIRM,
            conv: handles.1,
            first: Some(topic),
            second: Some(service),
            context: Some(self.context),
            arg2: usize::from(self.client == server),
            ..Event::default()
        };
        if event.call(server).is_err() {
            let mut s = store();
            s.hub.remove(handles.0);
            s.hub.remove(handles.1);
            return None;
        }
        let mut s = store();
        if s.hub
            .endpoints
            .get(&handles.0)
            .is_some_and(Endpoint::connected)
        {
            Some(handles.0)
        } else {
            s.hub.remove(handles.0);
            None
        }
    }

    fn connect(&self, list: usize) -> Option<usize> {
        for (server, name) in self.targets() {
            if list != 0 && name.is_some() && self.topic.is_some() {
                let s = store();
                if s.hub
                    .lists
                    .get(&list)?
                    .handles
                    .iter()
                    .filter_map(|h| s.hub.endpoints.get(h))
                    .any(|e| {
                        e.connected()
                            && e.matches(handle(&name), handle(&self.topic))
                            && s.hub
                                .endpoints
                                .get(&e.partner)
                                .is_some_and(|v| v.owner == server)
                    })
                {
                    continue;
                }
            }
            for (service, topic) in self.negotiate(server, name) {
                if let Some(h) = self.establish(server, service, topic, list) {
                    if list == 0 {
                        return Some(h);
                    }
                }
            }
        }
        if list != 0
            && store()
                .hub
                .lists
                .get(&list)
                .is_some_and(|l| !l.handles.is_empty())
        {
            return Some(list);
        }
        store().fail(self.client, DMLERR_NO_CONV_ESTABLISHED);
        None
    }
}

pub unsafe extern "win64" fn DdeConnect(
    id: u32,
    service: usize,
    topic: usize,
    context: *const u32,
) -> usize {
    Query::parse(id, service, topic, context)
        .and_then(|q| q.connect(0))
        .unwrap_or(0)
}

impl Hub {
    fn remove(&mut self, h: usize) {
        if let Some(e) = self.endpoints.remove(&h) {
            crate::user32::meter::released(1);
            if let Some(list) = self.lists.get_mut(&e.list) {
                list.handles.retain(|v| *v != h);
            }
        }
    }
}

fn disconnect(h: usize) -> BOOL {
    let (e, partner, interrupted) = {
        let mut s = store();
        let Some(e) = s.endpoint(h) else { return FALSE };
        if !e.connected() {
            s.hub.remove(h);
            return TRUE;
        }
        for handle in [h, e.partner] {
            if let Some(v) = s.hub.endpoints.get_mut(&handle) {
                v.status = (v.status & !ST_CONNECTED) | ST_TERMINATED;
            }
        }
        let partner = s.hub.endpoints.get(&e.partner).cloned();
        (e, partner, s.hub.transactions.cancel(h))
    };
    for signal in interrupted {
        signal.notify();
    }
    if let Some(ref other) = partner {
        let _ = Event {
            kind: XTYP_DISCONNECT,
            conv: e.partner,
            arg2: usize::from(other.owner == e.owner),
            ..Event::default()
        }
        .call(other.owner);
    }
    let mut s = store();
    s.hub.remove(h);
    // A server-initiated disconnect leaves a terminated client conversation
    // available for DdeReconnect until explicit release or uninitialization.
    if !partner.is_some_and(|other| other.client()) {
        s.hub.remove(e.partner);
    }
    TRUE
}

pub unsafe extern "win64" fn DdeImpersonateClient(h: usize) -> BOOL {
    let identity = {
        let mut s = store();
        let Some(e) = s.endpoint(h) else { return FALSE };
        if e.client() || !e.connected() || !s.hub.endpoints.get(&e.partner)
            .is_some_and(|client| client.connected() && client.client() && client.partner == h)
        {
            s.fail(e.owner, DMLERR_INVALIDPARAMETER);
            return FALSE;
        }
        e.identity
    };
    crate::user32::dde::quality::apply(identity)
}

pub unsafe extern "win64" fn DdeDisconnect(h: usize) -> BOOL {
    disconnect(h)
}

pub unsafe extern "win64" fn DdeConnectList(
    id: u32,
    service: usize,
    topic: usize,
    old: usize,
    ctx: *const u32,
) -> usize {
    let Some(q) = Query::parse(id, service, topic, ctx) else {
        return 0;
    };
    let (list, stale) = {
        let mut s = store();
        if old != 0 && !s.hub.lists.get(&old).is_some_and(|l| l.owner == id) {
            s.fail(id, DMLERR_INVALIDPARAMETER);
            return 0;
        }
        let Some(list) = s.hub.token() else {
            s.fail(id, DMLERR_LOW_MEMORY);
            return 0;
        };
        let mut handles = Vec::new();
        let mut stale = Vec::new();
        if let Some(previous) = s.hub.lists.remove(&old) {
            for h in previous.handles {
                if let Some(e) = s.hub.endpoints.get_mut(&h) {
                    if e.connected() && e.matches(service, topic) {
                        e.list = list;
                        handles.push(h);
                    } else {
                        stale.push(h);
                    }
                }
            }
        }
        s.hub.lists.insert(list, List { owner: id, handles });
        (list, stale)
    };
    for h in stale {
        disconnect(h);
    }
    if q.connect(list).is_some() {
        list
    } else {
        store().hub.lists.remove(&list);
        0
    }
}

pub unsafe extern "win64" fn DdeQueryNextServer(list: usize, previous: usize) -> usize {
    let mut s = store();
    let Some(group) = s.hub.lists.get(&list).filter(|v| s.owned(v.owner)) else {
        s.fail(0, DMLERR_INVALIDPARAMETER);
        return 0;
    };
    let start = if previous == 0 {
        0
    } else if let Some(index) = group.handles.iter().position(|&h| h == previous) {
        index + 1
    } else {
        let owner = group.owner;
        s.fail(owner, DMLERR_INVALIDPARAMETER);
        return 0;
    };
    group.handles[start..]
        .iter()
        .copied()
        .find(|h| s.hub.endpoints.get(h).is_some_and(Endpoint::connected))
        .unwrap_or(0)
}

pub unsafe extern "win64" fn DdeDisconnectList(list: usize) -> BOOL {
    let handles = {
        let mut s = store();
        if !s.hub.lists.get(&list).is_some_and(|v| s.owned(v.owner)) {
            s.fail(0, DMLERR_INVALIDPARAMETER);
            return FALSE;
        }
        s.hub.lists.remove(&list).unwrap().handles
    };
    for h in handles {
        let exists = store().hub.endpoints.contains_key(&h);
        if exists {
            disconnect(h);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn DdeSetUserHandle(h: usize, id: u32, user: usize) -> BOOL {
    let mut s = store();
    let Some(e) = s.endpoint(h) else { return FALSE };
    if id != QID_SYNC {
        if s.hub.transactions.set_user(h, id, user) {
            return TRUE;
        }
        s.fail(e.owner, DMLERR_UNFOUND_QUEUE_ID);
        return FALSE;
    }
    s.hub.endpoints.get_mut(&h).unwrap().user = user;
    TRUE
}

pub unsafe extern "win64" fn DdeQueryConvInfo(h: usize, id: u32, out: *mut u8) -> u32 {
    let mut s = store();
    let endpoint = h & !1;
    let e = if h & 1 == 0 {
        s.endpoint(endpoint)
    } else {
        // Query-only partner handles cannot be used to disconnect or
        // change another application's conversation.
        s.hub
            .endpoints
            .get(&endpoint)
            .filter(|e| {
                s.hub
                    .endpoints
                    .get(&e.partner)
                    .is_some_and(|peer| s.owned(peer.owner))
            })
            .cloned()
    };
    let Some(e) = e else { return 0 };
    if !guest::valid(out as usize, 4, false) {
        s.fail(e.owner, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    let cb = out.cast::<u32>().read_unaligned();
    let len = (cb as usize).min(CONVINFO_SIZE);
    if len < 4 || !guest::valid(out as usize, len, true) {
        s.fail(e.owner, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    let Some(txn) = s.hub.transactions.info(endpoint, &e, id) else {
        s.fail(e.owner, DMLERR_UNFOUND_QUEUE_ID);
        return 0;
    };
    let peer = s.hub.endpoints.get(&e.partner);
    let mut info = [0u8; CONVINFO_SIZE];
    for (at, value) in [
        (0, cb),
        (56, txn.format),
        (60, txn.kind),
        (64, e.status),
        (68, txn.state),
        (72, txn.error),
    ] {
        info[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [
        (8, txn.user),
        (16, peer.map_or(0, |_| e.partner | 1)),
        (24, e.service.handle()),
        (32, handle(&e.requested)),
        (40, e.topic.handle()),
        (48, txn.item),
        (80, e.list),
        (128, s.instances.get(&e.owner).map_or(0, |i| i.hwnd)),
        (
            136,
            peer.and_then(|v| s.instances.get(&v.owner))
                .map_or(0, |i| i.hwnd),
        ),
    ] {
        info[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    for (index, value) in e.context.iter().enumerate() {
        info[88 + 4 * index..92 + 4 * index].copy_from_slice(&value.to_le_bytes());
    }
    std::ptr::copy_nonoverlapping(info.as_ptr(), out, len);
    len as u32
}

pub(super) fn close(id: u32) {
    let windows = store()
        .hub
        .endpoints
        .iter()
        .filter_map(|(&h, e)| (e.owner == id).then_some(h))
        .collect::<Vec<_>>();
    for h in windows {
        let exists = store().hub.endpoints.contains_key(&h);
        if exists {
            disconnect(h);
        }
    }
    store().hub.lists.retain(|_, v| v.owner != id);
    unregister(id, 0);
}

#[cfg(test)]
mod tests;
