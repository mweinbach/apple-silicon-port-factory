//! ITfLangBarItemMgr on the current thread's TSF manager.
//!
//! ABI and interface IDs from Wine 12.0-rc2 include/ctfutb.idl,
//! Copyright 2010 Justin Chevrier, LGPL-2.1-or-later (LICENSE-LGPL-2.1).
//! Wine's dlls/msctf/msctf.c factory is a stub. The item collection, snapshot
//! ownership and forwarding of ITfSource subscriptions are implemented here.

use super::super::abi::*;
use super::{current_tid, tm_add_ref_common, tm_qi_common, tm_release_common, ThreadMgrObj};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Mutex};

const IID_ITEM_SINK: Guid = crate::com::guid("57dbe1a0-de25-11d2-afdd-00105a2799b5");
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct ItemInfo {
    service: Guid,
    item: Guid,
    style: u32,
    sort: u32,
    description: [u16; 32],
}
const _: () = assert!(std::mem::size_of::<ItemInfo>() == 104);
const _: () = assert!(std::mem::offset_of!(ItemInfo, description) == 40);

type Object = *mut c_void;

#[repr(C)]
pub(super) struct Vtbl {
    query_interface: unsafe extern "win64" fn(Object, *const u8, *mut Object) -> HRESULT,
    add_ref: unsafe extern "win64" fn(Object) -> u32,
    release: unsafe extern "win64" fn(Object) -> u32,
    enum_items: unsafe extern "win64" fn(Object, *mut Object) -> HRESULT,
    get_item: unsafe extern "win64" fn(Object, *const Guid, *mut Object) -> HRESULT,
    add_item: unsafe extern "win64" fn(Object, Object) -> HRESULT,
    remove_item: unsafe extern "win64" fn(Object, Object) -> HRESULT,
    advise_item_sink: unsafe extern "win64" fn(Object, Object, *mut u32, *const Guid) -> HRESULT,
    unadvise_item_sink: unsafe extern "win64" fn(Object, u32) -> HRESULT,
    get_item_floating_rect: unsafe extern "win64" fn(Object, u32, *const Guid, *mut i32) -> HRESULT,
    get_items_status: unsafe extern "win64" fn(Object, u32, *const Guid, *mut u32) -> HRESULT,
    get_item_num: unsafe extern "win64" fn(Object, *mut u32) -> HRESULT,
    get_items: unsafe extern "win64" fn(
        Object,
        u32,
        *mut Object,
        *mut ItemInfo,
        *mut u32,
        *mut u32,
    ) -> HRESULT,
    advise_items_sink:
        unsafe extern "win64" fn(Object, u32, *const Object, *const Guid, *mut u32) -> HRESULT,
    unadvise_items_sink: unsafe extern "win64" fn(Object, u32, *const u32) -> HRESULT,
}
const _: () = assert!(std::mem::size_of::<Vtbl>() == 15 * std::mem::size_of::<usize>());

impl_sub_iunknown!(
    from_iface,
    query_interface,
    add_ref,
    release,
    ThreadMgrObj,
    vtbl_langbar,
    tm_qi_common,
    tm_add_ref_common,
    tm_release_common
);

// An item owns one COM reference. Arc snapshots keep it alive across guest
// calls without invoking AddRef, Release or any ITfSource method under a lock.
struct Item {
    raw: usize,
    id: Guid,
}

impl Drop for Item {
    fn drop(&mut self) {
        unsafe { com_call_release(self.raw as Object) };
    }
}

impl Item {
    unsafe fn info(raw: Object) -> Result<ItemInfo, HRESULT> {
        if !valid_interface(raw, 5) {
            return Err(E_INVALIDARG);
        }
        let mut info = ItemInfo::default();
        let hr = com_call_slot(raw, 3, ptr::addr_of_mut!(info) as u64, 0, 0);
        if hr < 0 {
            Err(hr)
        } else {
            Ok(info)
        }
    }

    unsafe fn status(&self) -> Result<u32, HRESULT> {
        let mut value = 0u32;
        let hr = com_call_slot(self.raw as Object, 4, ptr::addr_of_mut!(value) as u64, 0, 0);
        if hr < 0 {
            Err(hr)
        } else {
            Ok(value)
        }
    }

    unsafe fn give_reference(&self) -> Object {
        let raw = self.raw as Object;
        com_call_add_ref(raw);
        raw
    }
}

struct Connection {
    item: Arc<Item>,
    source: usize,
    source_cookie: Option<u32>,
}

impl Connection {
    unsafe fn advise(item: Arc<Item>, sink: Object) -> Result<Self, HRESULT> {
        let mut source = ptr::null_mut();
        let hr = com_call_qi_bytes(item.raw as Object, guid_as_ptr(&IID_ITFSOURCE), &mut source);
        if hr < 0 || source.is_null() {
            return Err(CONNECT_E_CANNOTCONNECT);
        }
        let mut source_cookie = TF_INVALID_COOKIE;
        let hr = com_call_slot(
            source,
            3,
            guid_as_ptr(&IID_ITEM_SINK) as u64,
            sink as u64,
            ptr::addr_of_mut!(source_cookie) as u64,
        );
        if hr < 0 || source_cookie == TF_INVALID_COOKIE {
            com_call_release(source);
            return Err(if hr < 0 { hr } else { CONNECT_E_CANNOTCONNECT });
        }
        Ok(Self {
            item,
            source: source as usize,
            source_cookie: Some(source_cookie),
        })
    }

    fn disconnect(&mut self) -> HRESULT {
        let Some(cookie) = self.source_cookie else {
            return CONNECT_E_NOCONNECTION;
        };
        let hr = unsafe { com_call_slot(self.source as Object, 4, cookie as u64, 0, 0) };
        if hr >= 0 || hr == CONNECT_E_NOCONNECTION {
            self.source_cookie = None;
        }
        hr
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.source_cookie.is_some() {
            self.disconnect();
        }
        unsafe { com_call_release(self.source as Object) };
    }
}

#[derive(Default)]
pub(super) struct State {
    connections: HashMap<u32, Connection>,
    items: Vec<Arc<Item>>,
    next_cookie: u32,
}

impl State {
    fn lookup(&self, id: Guid) -> Option<Arc<Item>> {
        self.items.iter().find(|i| i.id == id).cloned()
    }

    fn attach(&mut self, connection: Connection) -> u32 {
        loop {
            self.next_cookie = self.next_cookie.wrapping_add(1);
            let cookie = self.next_cookie;
            if cookie != 0 && cookie != TF_INVALID_COOKIE && !self.connections.contains_key(&cookie)
            {
                self.connections.insert(cookie, connection);
                return cookie;
            }
        }
    }
}

// Keep the state itself alive during callbacks as well. A callback may
// release its manager or remove items during GetStatus or AdviseSink.
unsafe fn with_state(
    this: Object,
    f: impl FnOnce(Arc<Mutex<State>>) -> Result<HRESULT, HRESULT>,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mgr = &*from_iface(this);
    if mgr.tid != current_tid() {
        return RPC_E_WRONG_THREAD;
    }
    f(Arc::clone(&mgr.langbar)).unwrap_or_else(|hr| hr)
}

unsafe extern "win64" fn enum_items(this: Object, out: *mut Object) -> HRESULT {
    if !valid_output(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    with_state(this, |state| {
        let items = state.lock().unwrap().items.clone();
        let owned = items
            .iter()
            .map(|item| item.give_reference() as usize)
            .collect();
        out.write_unaligned(new_enum_tf_com(IID_IENUMTFLANGBARITEMS, owned, 0).cast());
        Ok(S_OK)
    })
}

unsafe extern "win64" fn get_item(this: Object, id: *const Guid, out: *mut Object) -> HRESULT {
    if !valid_output(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if !valid_array(id, 1, false) {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let found = state.lock().unwrap().lookup(id.read_unaligned());
        let Some(item) = found else {
            return Ok(S_FALSE);
        };
        out.write_unaligned(item.give_reference());
        Ok(S_OK)
    })
}

unsafe extern "win64" fn add_item(this: Object, raw: Object) -> HRESULT {
    if raw.is_null() {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let id = Item::info(raw)?.item;
        com_call_add_ref(raw);
        let owned = Arc::new(Item {
            raw: raw as usize,
            id,
        });
        let mut guard = state.lock().unwrap();
        if guard
            .items
            .iter()
            .any(|item| item.id == id || item.raw == raw as usize)
        {
            return Err(TF_E_ALREADY_EXISTS);
        }
        guard.items.push(owned);
        Ok(S_OK)
    })
}

unsafe extern "win64" fn remove_item(this: Object, raw: Object) -> HRESULT {
    if raw.is_null() {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        // RemoveItem asks GetInfo for the GUID. A second interface for
        // the same item need not have the original COM pointer address.
        let id = Item::info(raw)?.item;
        let (removed, connections) = {
            let mut guard = state.lock().unwrap();
            let index = guard.items.iter().position(|i| i.id == id).ok_or(E_FAIL)?;
            let item = guard.items.remove(index);
            let connections = guard
                .connections
                .extract_if(|_, subscription| Arc::ptr_eq(&subscription.item, &item))
                .collect::<Vec<_>>();
            (item, connections)
        };
        drop(connections);
        drop(removed);
        Ok(S_OK)
    })
}

unsafe extern "win64" fn get_item_num(this: Object, count: *mut u32) -> HRESULT {
    if !valid_output(count) {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let n = state.lock().unwrap().items.len();
        count.write_unaligned(u32::try_from(n).map_err(|_| E_UNEXPECTED)?);
        Ok(S_OK)
    })
}

unsafe extern "win64" fn get_items_status(
    this: Object,
    count: u32,
    ids: *const Guid,
    statuses: *mut u32,
) -> HRESULT {
    if !valid_array(ids, count, false) || !valid_array(statuses, count, true) {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let items = {
            let guard = state.lock().unwrap();
            (0..count as usize)
                .map(|i| guard.lookup(ids.add(i).read_unaligned()).ok_or(E_FAIL))
                .collect::<Result<Vec<_>, _>>()?
        };
        let statuses_read = items
            .iter()
            .map(|i| i.status())
            .collect::<Result<Vec<_>, _>>()?;
        for (i, status) in statuses_read.into_iter().enumerate() {
            statuses.add(i).write_unaligned(status);
        }
        Ok(S_OK)
    })
}

unsafe extern "win64" fn get_items(
    this: Object,
    count: u32,
    out: *mut Object,
    infos: *mut ItemInfo,
    statuses: *mut u32,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        if !valid_output(fetched) {
            return E_INVALIDARG;
        }
        fetched.write_unaligned(0);
    }
    // Only pcFetched is optional in ctfutb.h. The three parallel output
    // arrays must each be able to hold ulCount entries.
    if !valid_array(out, count, true)
        || !valid_array(infos, count, true)
        || !valid_array(statuses, count, true)
    {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let items: Vec<_> = state
            .lock()
            .unwrap()
            .items
            .iter()
            .take(count as usize)
            .cloned()
            .collect();
        let n = items.len() as u32;
        // Stage all fallible calls before transferring a single COM reference.
        let mut rows = Vec::with_capacity(items.len());
        for item in &items {
            rows.push((Item::info(item.raw as Object)?, item.status()?));
        }
        for (i, (info, status)) in rows.into_iter().enumerate() {
            infos.add(i).write_unaligned(info);
            statuses.add(i).write_unaligned(status);
            out.add(i).write_unaligned(items[i].give_reference());
        }
        if !fetched.is_null() {
            fetched.write_unaligned(n);
        }
        Ok(if n == count { S_OK } else { S_FALSE })
    })
}

unsafe extern "win64" fn advise_item_sink(
    this: Object,
    sink: Object,
    cookie: *mut u32,
    id: *const Guid,
) -> HRESULT {
    if !valid_interface(sink, 3) || !valid_output(cookie) {
        return E_POINTER;
    }
    advise_items_sink(this, 1, &sink, id, cookie)
}

unsafe extern "win64" fn advise_items_sink(
    this: Object,
    count: u32,
    sinks: *const Object,
    ids: *const Guid,
    cookies: *mut u32,
) -> HRESULT {
    if !valid_array(sinks, count, false)
        || !valid_array(ids, count, false)
        || !valid_array(cookies, count, true)
    {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        for i in 0..count as usize {
            cookies.add(i).write_unaligned(TF_INVALID_COOKIE);
        }
        let mut pending = Vec::new();
        for i in 0..count as usize {
            let sink = sinks.add(i).read_unaligned();
            if !valid_interface(sink, 3) {
                return Err(E_INVALIDARG);
            }
            let id = ids.add(i).read_unaligned();
            let item = state.lock().unwrap().lookup(id).ok_or(E_FAIL)?;
            pending.push(Connection::advise(item, sink)?);
        }
        let mut guard = state.lock().unwrap();
        // Revalidate after guest callbacks. Dropping pending subscriptions
        // rolls back any partial batch outside the lock on failure.
        if pending
            .iter()
            .any(|c| !guard.items.iter().any(|i| Arc::ptr_eq(i, &c.item)))
        {
            return Err(CONNECT_E_NOCONNECTION);
        }
        if pending.len() + guard.connections.len() > u32::MAX as usize - 1 {
            return Err(CONNECT_E_ADVISELIMIT);
        }
        for (i, connection) in pending.into_iter().enumerate() {
            cookies.add(i).write_unaligned(guard.attach(connection));
        }
        Ok(S_OK)
    })
}

unsafe extern "win64" fn unadvise_item_sink(this: Object, cookie: u32) -> HRESULT {
    unadvise_items_sink(this, 1, &cookie)
}

unsafe extern "win64" fn unadvise_items_sink(
    this: Object,
    count: u32,
    cookies: *const u32,
) -> HRESULT {
    if !valid_array(cookies, count, false) {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let connections = {
            let mut guard = state.lock().unwrap();
            let mut unique = HashSet::new();
            let mut ids = Vec::new();
            for i in 0..count as usize {
                let id = cookies.add(i).read_unaligned();
                if !guard.connections.contains_key(&id) || !unique.insert(id) {
                    return Err(CONNECT_E_NOCONNECTION);
                }
                ids.push(id);
            }
            ids.into_iter()
                .filter_map(|id| guard.connections.remove(&id).map(|c| (id, c)))
                .collect::<Vec<_>>()
        };
        let mut result = S_OK;
        for (id, mut connection) in connections {
            let hr = connection.disconnect();
            // A failed UnadviseSink can leave the subscription live. Retain
            // its original cookie for retry unless the source disappeared
            // during the guest call. Drop any displaced COM refs unlocked.
            if connection.source_cookie.is_some() {
                let mut guard = state.lock().unwrap();
                if guard
                    .items
                    .iter()
                    .any(|item| Arc::ptr_eq(item, &connection.item))
                {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        guard.connections.entry(id)
                    {
                        slot.insert(connection);
                    }
                }
            }
            if hr < 0 && result >= 0 {
                result = hr;
            }
        }
        Ok(result)
    })
}

unsafe extern "win64" fn get_item_floating_rect(
    this: Object,
    thread_id: u32,
    id: *const Guid,
    rect: *mut i32,
) -> HRESULT {
    // ctfutb.h requires a zero reserved thread ID. A registered item need
    // not be displayed. Only a floating bar could supply screen coordinates.
    if thread_id != 0 || !valid_array(id, 1, false) || !valid_array(rect, 4, true) {
        return E_INVALIDARG;
    }
    with_state(this, |state| {
        let id = id.read_unaligned();
        if state.lock().unwrap().lookup(id).is_some() {
            log::warn!("ITfLangBarItemMgr::GetItemFloatingRect: no floating window for {id:?}");
        }
        // Missing and undisplayed items have no rectangle. Leave the
        // caller's RECT untouched on the documented E_FAIL path.
        Err(E_FAIL)
    })
}

pub(super) static VTABLE: Vtbl = Vtbl {
    query_interface,
    add_ref,
    release,
    enum_items,
    get_item,
    add_item,
    remove_item,
    advise_item_sink,
    unadvise_item_sink,
    get_item_floating_rect,
    get_items_status,
    get_item_num,
    get_items,
    advise_items_sink,
    unadvise_items_sink,
};

pub(super) fn register() {
    register_vtable_ptrs(&[
        query_interface as *const () as usize,
        add_ref as *const () as usize,
        release as *const () as usize,
        enum_items as *const () as usize,
        get_item as *const () as usize,
        add_item as *const () as usize,
        remove_item as *const () as usize,
        advise_item_sink as *const () as usize,
        unadvise_item_sink as *const () as usize,
        get_item_floating_rect as *const () as usize,
        get_items_status as *const () as usize,
        get_item_num as *const () as usize,
        get_items as *const () as usize,
        advise_items_sink as *const () as usize,
        unadvise_items_sink as *const () as usize,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msctf::{TF_CreateLangBarItemMgr, TF_CreateLangBarMgr, TF_CreateThreadMgr};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    const FIRST: Guid = crate::com::guid("fa85bd4a-b6f0-43d9-bc1b-905bf03dd251");
    const SECOND: Guid = crate::com::guid("b81810e8-301f-4a28-9dc1-40c119a2f6c3");

    // Stack-owned fixtures implement only the methods exercised by these tests.
    #[repr(C)]
    struct Fixture {
        vtable: *const usize,
        refs: AtomicU32,
        id: Guid,
        source: Object,
        sinks: Mutex<SinkTable>,
        status: AtomicU32,
        reenter: AtomicUsize,
    }

    impl Fixture {
        fn new(vtable: &[usize], id: Guid, source: Object) -> Self {
            register_vtable_ptrs(vtable);
            Self {
                vtable: vtable.as_ptr(),
                refs: AtomicU32::new(1),
                id,
                source,
                sinks: Mutex::default(),
                status: AtomicU32::new(0),
                reenter: AtomicUsize::new(0),
            }
        }

        fn object(&mut self) -> Object {
            ptr::from_mut(self).cast()
        }

        fn refs(&self) -> u32 {
            self.refs.load(Ordering::Relaxed)
        }
    }

    unsafe extern "win64" fn qi(this: *mut Fixture, iid: *const u8, out: *mut Object) -> HRESULT {
        write_null_out(out);
        let target = match read_guid_from_bytes(iid) {
            Some(IID_IUNKNOWN | IID_ITEM_SINK) => this.cast(),
            Some(IID_ITFSOURCE) if !(*this).source.is_null() => (*this).source,
            _ => return E_NOINTERFACE,
        };
        com_call_add_ref(target);
        out.write_unaligned(target);
        S_OK
    }

    unsafe extern "win64" fn retain(this: *mut Fixture) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn release_ref(this: *mut Fixture) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::Relaxed) - 1
    }

    unsafe extern "win64" fn info(this: *mut Fixture, out: *mut ItemInfo) -> HRESULT {
        out.write_unaligned(ItemInfo {
            item: (*this).id,
            style: 16,
            ..ItemInfo::default()
        });
        S_OK
    }

    unsafe extern "win64" fn status(this: *mut Fixture, out: *mut u32) -> HRESULT {
        let mgr = (*this).reenter.swap(0, Ordering::Relaxed) as Object;
        if !mgr.is_null() {
            let hr = com_call_slot(mgr, 6, this as u64, 0, 0);
            if hr < 0 || (*this).refs.load(Ordering::Relaxed) < 2 {
                return E_FAIL;
            }
        }
        let value = (*this).status.load(Ordering::Relaxed);
        if value == u32::MAX {
            return E_FAIL;
        }
        out.write_unaligned(value);
        S_OK
    }

    unsafe extern "win64" fn advise(
        this: *mut Fixture,
        iid: *const u8,
        sink: Object,
        out: *mut u32,
    ) -> HRESULT {
        if read_guid_from_bytes(iid) != Some(IID_ITEM_SINK) {
            return CONNECT_E_CANNOTCONNECT;
        }
        sink_advise(&(*this).sinks, iid, sink, out)
    }

    unsafe extern "win64" fn unadvise(this: *mut Fixture, cookie: u32) -> HRESULT {
        if (*this).status.swap(0, Ordering::Relaxed) == u32::MAX {
            return E_FAIL;
        }
        sink_unadvise(&(*this).sinks, cookie)
    }

    fn methods(item: bool) -> [usize; 5] {
        [
            qi as *const () as usize,
            retain as *const () as usize,
            release_ref as *const () as usize,
            if item {
                info as *const ()
            } else {
                advise as *const ()
            } as usize,
            if item {
                status as *const ()
            } else {
                unadvise as *const ()
            } as usize,
        ]
    }

    #[test]
    fn rejected_buffers_leave_manager_and_enumerator_unchanged() {
        unsafe {
            // The last address cannot hold a pointer, a GUID or a ULONG.
            let bad = usize::MAX as Object;
            assert_eq!(TF_CreateLangBarItemMgr(bad.cast()), E_INVALIDARG);
            let mut mgr = NULL;
            assert_eq!(TF_CreateLangBarItemMgr(&mut mgr), S_OK);
            let vt = &*mgr.cast::<*const Vtbl>().read_unaligned();
            let mut invalid = bad;
            let broken = ptr::from_mut(&mut invalid).cast();
            assert_eq!((vt.add_item)(mgr, bad), E_INVALIDARG);
            assert_eq!((vt.add_item)(mgr, broken), E_INVALIDARG);
            assert_eq!((vt.get_item_num)(mgr, bad.cast()), E_INVALIDARG);
            let mut missing = bad;
            assert_eq!((vt.get_item)(mgr, bad.cast(), &mut missing), E_INVALIDARG);
            assert!(missing.is_null());
            let mut table = methods(true);
            table[2] = 0;
            let mut no_release = Fixture::new(&table, FIRST, NULL);
            assert_eq!((vt.add_item)(mgr, no_release.object()), E_INVALIDARG);
            assert_eq!(no_release.refs(), 1);
            let table = methods(true);
            let mut item = Fixture::new(&table, FIRST, NULL);
            let first = item.object();
            assert_eq!((vt.add_item)(mgr, first), S_OK);
            assert_eq!((vt.remove_item)(mgr, broken), E_INVALIDARG);
            assert_eq!((vt.enum_items)(mgr, bad.cast()), E_INVALIDARG);
            let mut info = ItemInfo::default();
            let mut flags = 0xab;
            let mut out = bad;
            assert_eq!(
                (vt.get_items)(mgr, 1, &mut out, &mut info, &mut flags, bad.cast()),
                E_INVALIDARG
            );
            assert_eq!((out, flags, item.refs()), (bad, 0xab, 2));
            let mut snapshot = NULL;
            assert_eq!((vt.enum_items)(mgr, &mut snapshot), S_OK);
            let mut count = 0xabu32;
            let fetched = ptr::addr_of_mut!(count) as u64;
            assert_eq!(
                com_call_slot(snapshot, 4, 1, bad as u64, fetched),
                E_INVALIDARG
            );
            assert_eq!((count, item.refs()), (0, 3));
            assert_eq!(
                com_call_slot(snapshot, 4, 1, ptr::addr_of_mut!(out) as u64, fetched),
                S_OK
            );
            assert_eq!((out, count, item.refs()), (first, 1, 4));
            com_call_release(out);
            com_call_release(snapshot);
            assert_eq!((vt.release)(mgr), 0);
            assert_eq!(item.refs(), 1);
        }
    }

    #[test]
    fn missing_and_undisplayed_items_have_no_screen_rectangle() {
        unsafe {
            let mut manager = NULL;
            assert_eq!(TF_CreateLangBarItemMgr(&mut manager), S_OK);
            let vt = &*manager.cast::<*const Vtbl>().read_unaligned();
            let rect = vt.get_item_floating_rect;
            let mut storage = [0xabu8; 18];
            let out = storage.as_mut_ptr().add(1).cast();
            assert_eq!(rect(manager, 1, &FIRST, out), E_INVALIDARG);
            assert_eq!(rect(manager, 0, ptr::null(), out), E_INVALIDARG);
            assert_eq!(rect(manager, 0, &FIRST, ptr::null_mut()), E_INVALIDARG);
            assert_eq!(rect(manager, 0, &FIRST, out), E_FAIL);
            let table = methods(true);
            let mut item = Fixture::new(&table, FIRST, NULL);
            assert_eq!((vt.add_item)(manager, item.object()), S_OK);
            assert_eq!(rect(manager, 0, &FIRST, out), E_FAIL);
            assert_eq!(storage, [0xab; 18]);
            assert_eq!((vt.release)(manager), 0);
            assert_eq!(item.refs(), 1);
        }
    }

    #[test]
    fn thread_manager_identity_and_reentrant_snapshot() {
        unsafe {
            assert_eq!(TF_CreateLangBarItemMgr(ptr::null_mut()), E_INVALIDARG);
            let mut slot = [0xabu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(TF_CreateLangBarItemMgr(out), S_OK);
            let mgr = out.read_unaligned();
            assert_eq!((slot[0], slot[9]), (0xab, 0xab));
            let vt = &*mgr.cast::<*const Vtbl>().read_unaligned();
            let mut tm = NULL;
            let mut queried = NULL;
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            assert_eq!(
                (vt.query_interface)(mgr, guid_as_ptr(&IID_IUNKNOWN), &mut queried),
                S_OK
            );
            assert_eq!(queried, tm);
            com_call_release(queried);
            let mut bar = NULL;
            assert_eq!(TF_CreateLangBarMgr(&mut bar), S_OK);
            let mut tid = 0u32;
            assert_eq!(
                com_call_slot(bar, 6, 0, out as u64, ptr::addr_of_mut!(tid) as u64),
                S_OK
            );
            assert_eq!(tid, current_tid());
            assert_eq!(out.read_unaligned(), mgr);
            com_call_release(out.read_unaligned());
            let other_tid = if tid == 1 { 2 } else { 1 };
            let mut owner = u32::MAX;
            assert_eq!(
                com_call_slot(
                    bar,
                    6,
                    other_tid,
                    out as u64,
                    ptr::addr_of_mut!(owner) as u64
                ),
                E_NOTIMPL
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(owner, u32::MAX);
            assert_eq!((slot[0], slot[9]), (0xab, 0xab));
            assert_eq!(com_call_slot(bar, 6, tid as u64, out as u64, 0), S_OK);
            assert_eq!(out.read_unaligned(), mgr);
            com_call_release(out.read_unaligned());
            com_call_release(bar);
            assert_eq!((vt.get_item_num)(mgr, ptr::null_mut()), E_INVALIDARG);

            let table = methods(true);
            let mut item = Fixture::new(&table, FIRST, NULL);
            let mut other = Fixture::new(&table, SECOND, NULL);
            item.status.store(0x10000, Ordering::Relaxed);
            let first = item.object();
            let second = other.object();
            assert_eq!((vt.add_item)(mgr, first), S_OK);
            assert_eq!((vt.add_item)(mgr, second), S_OK);
            assert_eq!((vt.add_item)(mgr, first), TF_E_ALREADY_EXISTS);
            assert_eq!(item.refs(), 2);
            let mut raw = [0xabu8; 34];
            let ids = raw.as_mut_ptr().add(1).cast::<Guid>();
            ids.write_unaligned(SECOND);
            ids.add(1).write_unaligned(FIRST);
            assert_eq!((vt.get_item)(mgr, ids, out), S_OK);
            assert_eq!(out.read_unaligned(), second);
            com_call_release(second);
            let mut statuses = [0xabu8; 14];
            let values = statuses.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!((vt.get_items_status)(mgr, 2, ids, values), S_OK);
            assert_eq!(
                (values.read_unaligned(), values.add(1).read_unaligned()),
                (0, 0x10000)
            );
            assert_eq!((statuses[0], statuses[9]), (0xab, 0xab));
            let mut n = 0;
            assert_eq!((vt.get_item_num)(mgr, &mut n), S_OK);
            assert_eq!(n, 2);

            let mut items = [NULL; 3];
            let mut info_storage = [0xcdu8; 314];
            let infos = info_storage.as_mut_ptr().add(1).cast::<ItemInfo>();
            assert_eq!(
                (vt.get_items)(mgr, 3, items.as_mut_ptr(), ptr::null_mut(), values, &mut n),
                E_INVALIDARG
            );
            assert_eq!((n, items, item.refs()), (0, [NULL; 3], 2));
            other.status.store(u32::MAX, Ordering::Relaxed);
            assert_eq!(
                (vt.get_items)(mgr, 3, items.as_mut_ptr(), infos, values, &mut n),
                E_FAIL
            );
            assert_eq!((n, items, item.refs()), (0, [NULL; 3], 2));
            assert_eq!(info_storage, [0xcd; 314]);
            other.status.store(2, Ordering::Relaxed);
            assert_eq!(
                (vt.get_items)(mgr, 3, items.as_mut_ptr(), infos, values, &mut n),
                S_FALSE
            );
            assert_eq!((n, items), (2, [first, second, NULL]));
            assert_eq!(statuses[9..], [0xab; 5]);
            assert_eq!(info_storage[209..], [0xcd; 105]);
            assert_eq!(infos.read_unaligned().item, FIRST);
            assert_eq!(infos.add(1).read_unaligned().item, SECOND);
            assert_eq!(
                (values.read_unaligned(), values.add(1).read_unaligned()),
                (0x10000, 2)
            );
            com_call_release(first);
            com_call_release(second);

            let mut enumerator = NULL;
            assert_eq!((vt.enum_items)(mgr, &mut enumerator), S_OK);
            let mut equivalent = Fixture::new(&table, SECOND, NULL);
            assert_eq!((vt.remove_item)(mgr, equivalent.object()), S_OK);
            assert_eq!(equivalent.refs(), 1);
            assert_eq!((vt.get_item)(mgr, ids, out), S_FALSE);
            assert!(out.read_unaligned().is_null());
            let mut result = [NULL; 2];
            assert_eq!(
                com_call_slot(
                    enumerator,
                    4,
                    2,
                    result.as_mut_ptr() as u64,
                    ptr::addr_of_mut!(n) as u64
                ),
                S_OK
            );
            assert_eq!(result, [first, second]);
            com_call_release(result[0]);
            com_call_release(result[1]);
            assert_eq!(com_call_slot(enumerator, 5, 0, 0, 0), S_OK);
            result.fill(NULL);
            assert_eq!(
                com_call_slot(enumerator, 4, 2, result.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(result, [first, second]);
            com_call_release(result[0]);
            com_call_release(result[1]);
            com_call_release(enumerator);
            assert_eq!(other.refs(), 1);

            item.reenter.store(mgr as usize, Ordering::Relaxed);
            assert_eq!((vt.get_items_status)(mgr, 1, ids.add(1), values), S_OK);
            assert_eq!(item.refs(), 1);
            assert_eq!((vt.get_item_num)(mgr, &mut n), S_OK);
            assert_eq!(n, 0);
            assert_eq!((vt.get_item)(mgr, ids.add(1), out), S_FALSE);
            assert!(out.read_unaligned().is_null());
            com_call_release(tm);
            assert_eq!((vt.release)(mgr), 0);
        }
    }

    #[test]
    fn item_sinks_forward_cookies_and_rollback_failed_batches() {
        unsafe {
            let mut mgr = NULL;
            assert_eq!(TF_CreateLangBarItemMgr(&mut mgr), S_OK);
            let vt = &*mgr.cast::<*const Vtbl>().read_unaligned();
            let item_table = methods(true);
            let source_table = methods(false);
            let mut source = Fixture::new(&source_table, GUID_NULL, NULL);
            let mut sink = Fixture::new(&item_table, GUID_NULL, NULL);
            let mut first = Fixture::new(&item_table, FIRST, source.object());
            let mut second = Fixture::new(&item_table, SECOND, NULL);
            let a = first.object();
            let b = second.object();
            assert_eq!((vt.add_item)(mgr, a), S_OK);
            assert_eq!((vt.add_item)(mgr, b), S_OK);
            let sinks = [sink.object(); 2];
            let mut cookies = [0; 2];
            assert_eq!(
                (vt.advise_item_sink)(mgr, NULL, &mut cookies[0], &FIRST),
                E_POINTER
            );
            assert_eq!(
                (vt.advise_item_sink)(mgr, sinks[0], ptr::null_mut(), &FIRST),
                E_POINTER
            );
            assert_eq!(
                (vt.advise_item_sink)(mgr, sinks[0], &mut cookies[0], ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                (vt.advise_items_sink)(
                    mgr,
                    2,
                    sinks.as_ptr(),
                    [FIRST, SECOND].as_ptr(),
                    cookies.as_mut_ptr()
                ),
                CONNECT_E_CANNOTCONNECT
            );
            assert_eq!(cookies, [TF_INVALID_COOKIE; 2]);
            assert_eq!((source.refs(), sink.refs()), (1, 1));
            assert_eq!(
                (vt.advise_item_sink)(mgr, sinks[0], &mut cookies[0], &FIRST),
                S_OK
            );
            assert_eq!((source.refs(), sink.refs()), (2, 2));
            source.status.store(u32::MAX, Ordering::Relaxed);
            assert_eq!((vt.unadvise_item_sink)(mgr, cookies[0]), E_FAIL);
            assert_eq!((source.refs(), sink.refs()), (2, 2));
            assert_eq!((vt.unadvise_item_sink)(mgr, cookies[0]), S_OK);
            assert_eq!(
                (vt.unadvise_item_sink)(mgr, cookies[0]),
                CONNECT_E_NOCONNECTION
            );
            assert_eq!((source.refs(), sink.refs()), (1, 1));
            assert_eq!(
                (vt.advise_items_sink)(
                    mgr,
                    2,
                    sinks.as_ptr(),
                    [FIRST; 2].as_ptr(),
                    cookies.as_mut_ptr()
                ),
                S_OK
            );
            assert_ne!(cookies[0], cookies[1]);
            assert_eq!((source.refs(), sink.refs()), (3, 3));
            assert_eq!(
                (vt.unadvise_items_sink)(mgr, 2, [cookies[0]; 2].as_ptr()),
                CONNECT_E_NOCONNECTION
            );
            assert_eq!((source.refs(), sink.refs()), (3, 3));
            assert_eq!((vt.remove_item)(mgr, a), S_OK);
            assert_eq!((source.refs(), sink.refs()), (1, 1));
            assert_eq!((vt.release)(mgr), 0);
            assert_eq!((first.refs(), second.refs()), (1, 1));
        }
    }
}
