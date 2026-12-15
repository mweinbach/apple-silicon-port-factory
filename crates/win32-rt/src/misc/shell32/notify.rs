//! Shell-level change notifications. Adapted from Wine 12.0-rc2,
//! dlls/shell32/changenotify.c, Copyright 2000 Juergen Schmied.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The SDK's SHChangeNotifyRegister and SHChangeNotification_Lock describe
//! two different window-message ABIs. For new delivery use real shared
//! sections, with one independent pair of PIDL pointers per mapped view.
//! This covers explicit notifications in this process. There is no background
//! filesystem watcher or printer namespace here.

use super::{parse_display_name_internal, read_pidl_bytes, same_shell_id};
use crate::kernel32::{file, memory, process, threads};
use crate::misc::shlwapi::{SHAllocShared, SHFreeShared, SHLockShared, SHUnlockShared};
use crate::types::*;
use crate::user32::{message, window};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

const INTERRUPT_LEVEL: u32 = 1;
const SHELL_LEVEL: u32 = 2;
const RECURSIVE_INTERRUPT: u32 = 0x1000;
const NEW_DELIVERY: u32 = 0x8000;

const IDLIST: u32 = 0;
const PATH_A: u32 = 1;
const DWORDS: u32 = 3;
const PATH_W: u32 = 5;
const TYPE_MASK: u32 = 0xff;

const RENAME: u32 = 0x0002_0001;
const UPDATE_IMAGE: u32 = 0x0000_8000;
const EXTENDED: u32 = 0x0400_0000;
const ASSOC_CHANGED: u32 = 0x0800_0000;
const INTERRUPT: u32 = 0x8000_0000;
const SIMPLE: u32 = 0x0007_ffff & !(RENAME | UPDATE_IMAGE);

struct Watch {
    root: Option<Vec<u8>>,
    recursive: bool,
    suspended: bool,
}

#[derive(Clone, Copy)]
struct Recipient {
    hwnd: usize,
    msg: u32,
    sources: u32,
}

struct Subscription {
    owner: Arc<()>,
    recipient: Recipient,
    events: u32,
    watches: Vec<Watch>,
}

struct Clients {
    entries: BTreeMap<u32, Subscription>,
    pending: Vec<(u32, Option<Subscription>)>,
}

static CLIENTS: Mutex<Clients> = Mutex::new(Clients {
    entries: BTreeMap::new(),
    pending: Vec::new(),
});

thread_local! {
    static ASYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Clients {
    // The SDK's SCNRT_ENABLE is per calling thread. Our shell has no
    // background file watcher, so the dispatcher consumes the pending
    // changes in order before each observation and on SCNRT_DISABLE.
    fn drain(&mut self) {
        for (id, change) in self.pending.drain(..) {
            if let Some(sub) = change {
                self.entries.insert(id, sub);
            } else {
                self.entries.remove(&id);
            }
        }
    }

    fn contains(&self, id: u32) -> bool {
        self.pending
            .iter()
            .rev()
            .find(|(key, _)| *key == id)
            .map_or_else(|| self.entries.contains_key(&id), |(_, sub)| sub.is_some())
    }

    fn queue(&mut self, id: u32, change: Option<Subscription>) {
        self.pending.push((id, change));
        if self.pending.len() >= 32 || !ASYNC.with(std::cell::Cell::get) {
            self.drain();
        }
    }
}

fn active() -> std::sync::MutexGuard<'static, Clients> {
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    clients.drain();
    clients
}

pub unsafe extern "win64" fn SHChangeNotifyRegisterThread(status: i32) {
    match status {
        0 => ASYNC.with(|flag| flag.set(true)),
        1 => {
            ASYNC.with(|flag| flag.set(false));
            drop(active());
        }
        _ => crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER),
    }
}

pub(super) fn forget_window(hwnd: usize) {
    active().entries.retain(|_, sub| sub.recipient.hwnd != hwnd);
}

// Windows.Storage #761, SHChangeNotifyDeregisterWindow (x64 RVA 0x55e400).
// Remove all subscriptions for this HWND, including queued registrations.
pub(crate) unsafe extern "win64" fn deregister_window(hwnd: HWND) {
    forget_window(hwnd as usize);
}

fn fail(code: u32) -> u32 {
    crate::teb::set_last_error(code);
    0
}

// This private registration protocol was retired in Vista. The ordinal
// still resolves in the Wine table, but modern subscribers register immutable
// SHChangeNotifyEntry snapshots. In particular none of the four DWORDs in
// the Wine declaration authorizes dereferencing a native pointer.
// https://www.geoffchappell.com/studies/windows/shell/shell32/history/ords400.htm
pub(super) unsafe extern "win64" fn SHChangeNotifyUpdateEntryList(
    a: u32,
    b: u32,
    c: u32,
    d: u32,
) -> BOOL {
    if a | b | c | d == 0 {
        return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
    }
    let has_watches = !active().entries.is_empty();
    if !has_watches {
        return fail(err::ERROR_INVALID_HANDLE) as BOOL;
    }
    fail(super::wine_execution::retired_shell_error()) as BOOL
}

pub unsafe extern "win64" fn SHChangeNotifyRegister(
    hwnd: HWND,
    sources: i32,
    events: i32,
    msg: u32,
    count: i32,
    entries: *const c_void,
) -> u32 {
    register(hwnd, sources, events, msg, count, entries, Arc::new(()))
}

// The public counter lives in a writable guest cell. An SCN client may
// outlive deregistration and reuse of its number by a different subscriber.
pub(in crate::misc) struct WorkerSubscription(u32, Arc<()>);

impl WorkerSubscription {
    pub(in crate::misc) unsafe fn register(
        hwnd: HWND, sources: i32, events: i32, msg: u32, entry: *const c_void,
    ) -> Option<Self> {
        let owner = Arc::new(());
        let id = register(hwnd, sources, events, msg, 1, entry, owner.clone());
        (id != 0).then_some(Self(id, owner))
    }

    pub(in crate::misc) fn live(&self) -> bool {
        active().entries.get(&self.0).is_some_and(|sub| self.owns(sub))
    }

    fn owns(&self, sub: &Subscription) -> bool {
        Arc::ptr_eq(&sub.owner, &self.1)
    }

    pub(in crate::misc) fn remove(&self) -> bool {
        let mut clients = active();
        if clients.entries.get(&self.0).is_some_and(|sub| self.owns(sub)) {
            clients.entries.remove(&self.0);
            return true;
        }
        false
    }
}

unsafe fn register(
    hwnd: HWND, sources: i32, events: i32, msg: u32, count: i32, entries: *const c_void,
    owner: Arc<()>,
) -> u32 {
    let sources = sources as u32;
    if hwnd.is_null()
        || !window::exists(hwnd as usize)
        || sources & !(NEW_DELIVERY | RECURSIVE_INTERRUPT | SHELL_LEVEL | INTERRUPT_LEVEL) != 0
        || sources & (SHELL_LEVEL | INTERRUPT_LEVEL) == 0
        || (sources & RECURSIVE_INTERRUPT != 0 && sources & INTERRUPT_LEVEL == 0)
        || events as u32 & !INTERRUPT == 0
        || count <= 0
        || count as usize > super::MAX_SELECTION_ITEMS
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if sources & SHELL_LEVEL == 0 {
        // Only explicit shell changes are available without a filesystem watcher.
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    // SHChangeNotifyEntry is a native pointer, BOOL and four bytes of padding.
    // Copy fields separately. The guest need not initialize the padding.
    let count = count as usize;
    if entries.is_null() || memory::inaccessible(entries as usize, count * 16, false).is_some() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut watches = Vec::new();
    if watches.try_reserve_exact(count).is_err() {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut remaining = super::MAX_SELECTION_BYTES;
    for i in 0..count {
        let item = entries.cast::<u8>().add(i * 16);
        let pidl = item.cast::<*const u8>().read_unaligned();
        let recursive = item.add(8).cast::<BOOL>().read_unaligned() != FALSE;
        if !recursive && sources & RECURSIVE_INTERRUPT != 0 {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let root = if pidl.is_null() {
            None
        } else {
            let Some(data) = read_pidl_bytes(pidl) else {
                return fail(err::ERROR_INVALID_PARAMETER);
            };
            let Some(budget) = remaining.checked_sub(data.len()) else {
                return fail(err::ERROR_NOT_ENOUGH_MEMORY);
            };
            remaining = budget;
            Some(data)
        };
        watches.push(Watch {
            root,
            recursive,
            suspended: false,
        });
    }
    let sub = Subscription {
        owner: owner.clone(),
        recipient: Recipient {
            hwnd: hwnd as usize,
            msg,
            sources,
        },
        events: events as u32,
        watches,
    };
    let id = {
        let mut clients = CLIENTS.lock().unwrap();
        let id = loop {
            let id = crate::misc::windows_storage::globals::next_change_id();
            if id != 0 && !clients.contains(id) {
                break id;
            }
        };
        clients.queue(id, Some(sub));
        id
    };
    if !window::exists(hwnd as usize) {
        WorkerSubscription(id, owner).remove();
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    id
}

// The Windows SDK identifies NTSHChangeNotifyRegister as the new-delivery
// variant. The old ordinal is still useful for programs predating Vista.
pub(super) unsafe extern "win64" fn nt_register(
    hwnd: HWND,
    sources: i32,
    events: i32,
    msg: u32,
    count: i32,
    entries: *const c_void,
) -> u32 {
    SHChangeNotifyRegister(
        hwnd,
        sources | NEW_DELIVERY as i32,
        events,
        msg,
        count,
        entries,
    )
}

pub unsafe extern "win64" fn SHChangeNotifyDeregister(id: u32) -> BOOL {
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if !clients.contains(id) {
        return FALSE;
    }
    clients.queue(id, None);
    TRUE
}

// Both inputs have already passed the PIDL parser. Compare each component
// with ILFindChild's rules so a change in attributes or case doesn't hide
// a match. A single-folder watch includes its direct children.
fn matches_path(mut watched: &[u8], mut changed: &[u8], recursive: bool) -> bool {
    let size = |v: &[u8]| u16::from_le_bytes([v[0], v[1]]) as usize;
    while size(watched) != 0 {
        let a = size(watched);
        let b = size(changed);
        if b == 0 || !same_shell_id(&watched[..a], &changed[..b]) {
            return false;
        }
        watched = &watched[a..];
        changed = &changed[b..];
    }
    recursive || size(changed) == 0 || size(&changed[size(changed)..]) == 0
}

// Microsoft US 6,766,399, Fig. 2, describes temporarily suspending
// notification handles for a monitored volume and optionally its children.
// Operate only on currently registered process-local PIDL watches. Never
// keep the caller's pointer or acquire or release a host filesystem lock.
pub unsafe extern "win64" fn SHChangeNotifySuspendResume(
    suspend: BOOL,
    pidl: *const u8,
    recursive: BOOL,
    reserved: DWORD,
) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
    }
    let Some(target) = read_pidl_bytes(pidl) else {
        return fail(err::ERROR_INVALID_PARAMETER) as BOOL;
    };
    let mut clients = active();
    let mut matched = false;
    for entry in clients.entries.values_mut() {
        for watch in &mut entry.watches {
            let root = watch.root.as_deref().unwrap_or(&[0, 0]);
            if matches_path(&target, root, true)
                && (recursive != FALSE || matches_path(root, &target, true))
            {
                watch.suspended = suspend != FALSE;
                matched = true;
            }
        }
    }
    if matched {
        TRUE
    } else {
        fail(err::ERROR_NOT_FOUND) as BOOL
    }
}

type Items = [Vec<u8>; 2];

impl Subscription {
    fn wants(&self, event: u32, items: &Items) -> bool {
        let kind = event & !INTERRUPT;
        let source = if event & INTERRUPT != 0 {
            INTERRUPT_LEVEL
        } else {
            SHELL_LEVEL
        };
        if self.recipient.sources & source == 0 || kind & self.events == 0 {
            return false;
        }
        if matches!(kind, ASSOC_CHANGED | UPDATE_IMAGE) {
            return true;
        }
        self.watches
            .iter()
            .filter(|watch| !watch.suspended)
            .any(|watch| match &watch.root {
                None => true,
                Some(root) => items
                    .iter()
                    .any(|item| !item.is_empty() && matches_path(root, item, watch.recursive)),
            })
    }
}

unsafe fn path_item(ty: u32, raw: *const c_void) -> Option<Vec<u8>> {
    let path = if ty == PATH_A {
        if memory::IsBadStringPtrA(raw.cast(), super::MAX_PATH_CHARS) != FALSE {
            return None;
        }
        let bytes = crate::strings::read_ansi_bytes_z(raw.cast(), super::MAX_PATH_CHARS);
        if bytes.len() == super::MAX_PATH_CHARS {
            return None;
        }
        String::from_utf8(bytes).ok()?
    } else {
        if memory::IsBadStringPtrW(raw.cast(), super::MAX_PATH_CHARS) != FALSE {
            return None;
        }
        super::wine_paths::path_w(raw.cast()).ok()?
    };
    // Deleted files and rename sources usually no longer exist.
    Some(parse_display_name_internal(&path, false).ok()?.1)
}

unsafe fn decode_event(kind: u32, ty: u32, a: *const c_void, b: *const c_void) -> Option<Items> {
    if kind == ASSOC_CHANGED && ty == IDLIST && a.is_null() && b.is_null() {
        return Some([Vec::new(), Vec::new()]);
    }
    if kind == UPDATE_IMAGE && ty == DWORDS && a.is_null() {
        // SHChangeDWORDAsIDList is packed. The SHCNF_DWORD input is in
        // dwItem2, while the delivered PIDL stores the index in dwItem1.
        let mut item = vec![0u8; 12];
        item[0..2].copy_from_slice(&10u16.to_le_bytes());
        item[2..6].copy_from_slice(&(b as usize as u32).to_le_bytes());
        return Some([item, Vec::new()]);
    }
    if kind == 0 || a.is_null() {
        return None;
    }
    if kind & !SIMPLE == 0 {
        if !b.is_null() {
            return None;
        }
    } else if kind & !RENAME == 0 {
        if b.is_null() {
            return None;
        }
    } else if !matches!(kind, UPDATE_IMAGE | EXTENDED) || ty != IDLIST {
        return None;
    }
    let mut items = [Vec::new(), Vec::new()];
    for (dest, src) in items.iter_mut().zip([a, b]) {
        if src.is_null() {
            continue;
        }
        *dest = match ty {
            IDLIST => read_pidl_bytes(src.cast())?,
            PATH_A | PATH_W => path_item(ty, src)?,
            _ => return None,
        };
    }
    Some(items)
}

// Wine's Win64 new_delivery_notification begins with event, two PIDL sizes
// and space for the two per-view pointers. The second PIDL is DWORD-aligned.
const HEADER: usize = 32;
fn aligned(n: usize) -> usize {
    (n + 3) & !3
}

unsafe fn share(event: i32, items: &Items, pid: u32) -> HANDLE {
    let mid = HEADER + aligned(items[0].len());
    let mut bytes = vec![0u8; mid + items[1].len()];
    bytes[..4].copy_from_slice(&event.to_le_bytes());
    bytes[4..8].copy_from_slice(&(items[0].len() as u32).to_le_bytes());
    bytes[8..12].copy_from_slice(&(items[1].len() as u32).to_le_bytes());
    bytes[HEADER..HEADER + items[0].len()].copy_from_slice(&items[0]);
    bytes[mid..].copy_from_slice(&items[1]);
    SHAllocShared(bytes.as_ptr().cast(), bytes.len() as u32, pid)
}

// A second lock of one section can map it at another base. Do not put
// pointers in the section where they could invalidate the first lock.
static LOCKS: Mutex<BTreeMap<usize, Box<[usize; 2]>>> = Mutex::new(BTreeMap::new());

unsafe fn validate_view(data: *mut u8, extent: usize) -> Option<(i32, [usize; 2])> {
    // SHAllocShared prepends an unsigned byte count. Never trust it or the
    // inner sizes past the actual file-mapping extent.
    if extent < 4 + HEADER {
        return None;
    }
    let n = data.sub(4).cast::<u32>().read_unaligned() as usize;
    if n < HEADER || n > extent - 4 {
        return None;
    }
    let event = data.cast::<i32>().read_unaligned();
    let first = data.add(4).cast::<u32>().read_unaligned() as usize;
    let second = data.add(8).cast::<u32>().read_unaligned() as usize;
    let mid = HEADER + aligned(first);
    if first > 0x10_0002 || second > 0x10_0002 || mid + second != n {
        return None;
    }
    let mut pair = [0; 2];
    for (slot, (offset, len)) in pair.iter_mut().zip([(HEADER, first), (mid, second)]) {
        if len == 0 {
            continue;
        }
        let base = data.add(offset);
        let mut pos = 0;
        loop {
            if pos + 2 > len {
                return None;
            }
            let cb = base.add(pos).cast::<u16>().read_unaligned() as usize;
            if cb == 0 {
                if pos + 2 != len {
                    return None;
                }
                break;
            }
            if cb < 2 {
                return None;
            }
            pos += cb;
        }
        *slot = base as usize;
    }
    Some((event, pair))
}

pub unsafe extern "win64" fn SHChangeNotification_Lock(
    handle: HANDLE,
    pid: u32,
    pidls: *mut *mut *mut u8,
    event: *mut i32,
) -> HANDLE {
    if handle.is_null()
        || pid != process::GetCurrentProcessId()
        || (!pidls.is_null()
            && memory::inaccessible(pidls as usize, size_of::<usize>(), true).is_some())
        || (!event.is_null()
            && memory::inaccessible(event as usize, size_of::<i32>(), true).is_some())
    {
        return null_mut();
    }
    // Hold the same section alive between the extent query and the map,
    // even if another thread closes the sender's handle.
    let current = process::GetCurrentProcess();
    let mut copy = null_mut();
    if threads::DuplicateHandle(current, handle, current, &mut copy, 0, FALSE, 2) == FALSE {
        return null_mut();
    }
    let extent = file::mapping_size(copy);
    let view = if extent.is_some() {
        SHLockShared(copy, pid)
    } else {
        null_mut()
    };
    threads::CloseHandle(copy);
    if view.is_null() {
        return null_mut();
    }
    let Some((id, pair)) = validate_view(view.cast(), extent.unwrap_or(0) as usize) else {
        SHUnlockShared(view);
        return null_mut();
    };
    let mut pair = Box::new(pair);
    if !pidls.is_null() {
        pidls.write_unaligned(pair.as_mut_ptr().cast());
    }
    if !event.is_null() {
        event.write_unaligned(id);
    }
    LOCKS.lock().unwrap().insert(view as usize, pair);
    view
}

pub unsafe extern "win64" fn SHChangeNotification_Unlock(lock: HANDLE) -> BOOL {
    if LOCKS.lock().unwrap().remove(&(lock as usize)).is_none() {
        return FALSE;
    }
    SHUnlockShared(lock)
}

// SHFileOperation and SHCreateDirectory should publish the same changes
// as an explicit client call. Keep unmapped host paths out of PIDLs.
fn file_change(event: i32, from: &std::path::Path, to: Option<&std::path::Path>) {
    if active().entries.is_empty() {
        return;
    }
    let Some(from) = crate::path::to_win(from) else {
        return;
    };
    let from = crate::strings::to_wide_z(&from);
    let to = match to {
        None => None,
        Some(to) => {
            let Some(to) = crate::path::to_win(to) else {
                return;
            };
            Some(crate::strings::to_wide_z(&to))
        }
    };
    let saved = crate::teb::last_error();
    unsafe {
        SHChangeNotify(
            event,
            PATH_W,
            from.as_ptr().cast(),
            to.as_ref().map_or(std::ptr::null(), |p| p.as_ptr().cast()),
        );
    }
    crate::teb::set_last_error(saved);
}

pub(super) fn created(path: &std::path::Path, directory: bool) {
    file_change(if directory { 0x8 } else { 0x2 }, path, None);
}

pub(super) fn removed(path: &std::path::Path, directory: bool) {
    file_change(if directory { 0x10 } else { 0x4 }, path, None);
}

pub(super) fn renamed(src: &std::path::Path, dst: &std::path::Path, directory: bool) {
    file_change(if directory { 0x20000 } else { 0x1 }, src, Some(dst));
}

pub unsafe extern "win64" fn SHChangeNotify(
    event: i32,
    flags: u32,
    item1: *const c_void,
    item2: *const c_void,
) {
    deliver_change(event, flags, item1, item2, true)
}

pub(super) unsafe fn deliver_change(
    event: i32,
    flags: u32,
    item1: *const c_void,
    item2: *const c_void,
    notify_internals: bool,
) {
    let kind = event as u32 & !INTERRUPT;
    let Some(mut items) = decode_event(kind, flags & TYPE_MASK, item1, item2) else {
        log::debug!("SHChangeNotify: unsupported event or payload {event:#x}, flags={flags:#x}");
        return;
    };
    if notify_internals && kind == ASSOC_CHANGED {
        super::wine_icons::invalidate_icon_cache();
    }
    // Like Wine, take a snapshot and release the subscription lock before
    // dispatch. The recipient can itself unregister, destroy a window, or
    // send another notification. SendMessage retains the payload through
    // the callback even for callers omitting SHCNF_FLUSH.
    let recipients = active()
        .entries
        .values()
        .filter(|s| s.wants(event as u32, &items))
        .map(|s| s.recipient)
        .collect::<Vec<_>>();
    let pid = process::GetCurrentProcessId();
    let mut shared: HANDLE = null_mut();
    for dst in recipients {
        if !window::exists(dst.hwnd) {
            continue;
        }
        let (wp, lp) = if dst.sources & NEW_DELIVERY != 0 {
            if shared.is_null() {
                shared = share(event, &items, pid);
                if shared.is_null() {
                    continue;
                }
            }
            (shared as usize, pid as isize)
        } else {
            let mut pair = items.each_mut().map(|v| {
                if v.is_empty() {
                    null_mut()
                } else {
                    v.as_mut_ptr()
                }
            });
            message::SendMessageA(
                dst.hwnd as HWND,
                dst.msg,
                pair.as_mut_ptr() as usize,
                event as isize,
            );
            continue;
        };
        message::SendMessageA(dst.hwnd as HWND, dst.msg, wp, lp);
    }
    if !shared.is_null() {
        SHFreeShared(shared, pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn orders_and_names_share_the_live_subscription_table() {
        for (slot, name, proc) in [
            (
                2,
                "SHChangeNotifyRegister",
                SHChangeNotifyRegister as *const (),
            ),
            (
                4,
                "SHChangeNotifyDeregister",
                SHChangeNotifyDeregister as *const (),
            ),
            (
                644,
                "SHChangeNotification_Lock",
                SHChangeNotification_Lock as *const (),
            ),
            (
                645,
                "SHChangeNotification_Unlock",
                SHChangeNotification_Unlock as *const (),
            ),
        ] {
            for dll in ["shell32.dll", "windows.storage.dll"] {
                assert_eq!(crate::lookup(dll, name), Some(proc));
                assert_eq!(crate::lookup_ordinal(dll, slot), Some(proc));
            }
        }
        for (dll, slot, hidden, proc) in [
            (
                "shell32.dll",
                640,
                "NTSHChangeNotifyRegister",
                nt_register as *const (),
            ),
            (
                "shell32.dll",
                641,
                "NTSHChangeNotifyDeregister",
                SHChangeNotifyDeregister as *const (),
            ),
            (
                "shlwapi.dll",
                394,
                "SHChangeNotifyWrap",
                SHChangeNotify as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal(dll, slot), Some(proc));
            assert!(crate::lookup(dll, hidden).is_none());
            assert!(crate::lookup(dll, &format!("#{slot}")).is_none());
        }
    }

    #[test]
    fn section_views_outlive_sender_and_keep_private_pidls() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            // The first list has an odd byte length. The second one starts
            // at the next DWORD boundary, independently in each view.
            let items = [vec![3, 0, 0xa5, 0, 0], vec![4, 0, 0x33, 0x42, 0, 0]];
            let handle = share(1, &items, pid);
            assert!(!handle.is_null());
            let mut outputs = [0x5a_u8; 15];
            let lists = outputs.as_mut_ptr().add(1).cast::<*mut *mut u8>();
            let kind = outputs.as_mut_ptr().add(9).cast::<i32>();
            assert!(SHChangeNotification_Lock(handle, 0, lists, kind).is_null());
            assert_eq!(outputs, [0x5a; 15]);
            let a = SHChangeNotification_Lock(handle, pid, lists, kind);
            assert!(!a.is_null());
            assert_eq!(kind.read_unaligned(), 1);
            assert_eq!((outputs[0], outputs[13], outputs[14]), (0x5a, 0x5a, 0x5a));
            let old = lists.read_unaligned();
            let first = old.read_unaligned();
            let b = SHChangeNotification_Lock(handle, pid, lists, null_mut());
            assert!(!b.is_null());
            assert_ne!(a, b);
            let new = lists.read_unaligned();
            assert_ne!(old, new);
            assert_ne!(first, new.read_unaligned());
            assert_eq!(old.read_unaligned(), first);
            assert_ne!(SHFreeShared(handle, pid), FALSE);
            assert!(SHChangeNotification_Lock(handle, pid, null_mut(), null_mut()).is_null());
            for (pair, lock) in [(old, a), (new, b)] {
                for (idx, item) in items.iter().enumerate() {
                    assert_eq!(
                        read_pidl_bytes(pair.add(idx).read_unaligned()).as_ref(),
                        Some(item)
                    );
                }
                assert_eq!(SHChangeNotification_Unlock(lock), TRUE);
                assert_eq!(SHChangeNotification_Unlock(lock), FALSE);
            }
        }
    }

    #[test]
    fn malformed_section_lengths_are_never_exposed_as_pidls() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            for bytes in [
                vec![0u8; 8],
                {
                    let mut v = vec![0u8; HEADER];
                    v[4..8].fill(0xff);
                    v
                },
                {
                    let mut v = vec![0u8; HEADER + 4];
                    v[4] = 4;
                    v[HEADER] = 5;
                    v
                },
                {
                    let mut v = vec![0u8; HEADER + 4];
                    v[4] = 4;
                    v[HEADER] = 1;
                    v
                },
            ] {
                let handle = SHAllocShared(bytes.as_ptr().cast(), bytes.len() as u32, pid);
                assert!(!handle.is_null());
                let mut kind = 1234;
                assert!(SHChangeNotification_Lock(handle, pid, null_mut(), &mut kind).is_null());
                assert_eq!(kind, 1234);
                assert_eq!(SHFreeShared(handle, pid), TRUE);
            }
            assert_eq!(SHChangeNotification_Unlock(null_mut()), FALSE);
        }
    }

    #[test]
    fn image_index_and_rename_shapes() {
        unsafe {
            let items = decode_event(
                UPDATE_IMAGE,
                DWORDS,
                null(),
                0x12345678usize as *const c_void,
            )
            .unwrap();
            assert_eq!(items[0], [10, 0, 0x78, 0x56, 0x34, 0x12, 0, 0, 0, 0, 0, 0]);
            assert!(items[1].is_empty());
            let first = [4u8, 0, 0xaa, 0xbb, 0, 0];
            let second = [3u8, 0, 0xcd, 0, 0];
            let a = first.as_ptr().cast();
            let b = second.as_ptr().cast();
            assert!(decode_event(ASSOC_CHANGED, IDLIST, a, null()).is_none());
            assert!(decode_event(1, IDLIST, a, null()).is_none());
            assert!(decode_event(2, IDLIST, a, b).is_none());
            assert!(decode_event(1 | 2, IDLIST, a, b).is_none());
            assert_eq!(
                decode_event(UPDATE_IMAGE, IDLIST, a, b),
                Some([first.to_vec(), second.to_vec()])
            );
        }
    }

    type Worker = unsafe extern "win64" fn(usize, HWND, u32, u32, usize, isize) -> HWND;
    const OLD: u32 = 0x8561;
    const NEW: u32 = 0x8562;
    #[derive(Debug, PartialEq)]
    struct Notice(u32, i32, [Option<String>; 2]);
    thread_local! {
        static SEEN: std::cell::RefCell<Vec<Notice>> = const {std::cell::RefCell::new(Vec::new())};
        static REMOVE: std::cell::Cell<u32> = const {std::cell::Cell::new(0)};
    }

    unsafe extern "win64" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        if !matches!(msg, OLD | NEW) {
            return crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp);
        }
        let mut event = lp as i32;
        let mut pair = wp as *mut *mut u8;
        let lock = if msg == NEW {
            pair = null_mut();
            SHChangeNotification_Lock(wp as HANDLE, lp as u32, &mut pair, &mut event)
        } else {
            null_mut()
        };
        if !pair.is_null() {
            let paths = [0, 1].map(|i| {
                read_pidl_bytes(pair.add(i).read_unaligned())
                    .and_then(|v| super::super::decode_pidl_bytes_to_path(&v))
            });
            SEEN.with(|v| v.borrow_mut().push(Notice(msg, event, paths)));
        }
        if !lock.is_null() {
            SHChangeNotification_Unlock(lock);
        }
        if msg == NEW {
            let id = REMOVE.with(|id| id.replace(0));
            if id != 0 {
                SHChangeNotifyDeregister(id);
            }
        }
        0
    }

    #[test]
    fn asynchronous_registration_preserves_order_and_synchronizes_on_disable() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let create: Worker =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 278).unwrap());
            let proc = crate::user32::register_typed_host_wndproc(wndproc);
            let hwnd = create(proc, -3isize as HWND, 0, 0, 0, 0);
            assert!(!hwnd.is_null());
            SHChangeNotifyRegisterThread(-1);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            SHChangeNotifyRegisterThread(0);
            let entry = [0u64; 2];
            let register = || SHChangeNotifyRegister(hwnd, 2, 2, OLD, 1, entry.as_ptr().cast());
            let first = register();
            assert_ne!(first, 0);
            assert_eq!(SHChangeNotifyDeregister(first), TRUE);
            assert_eq!(SHChangeNotifyDeregister(first), FALSE);
            let second = register();
            assert_ne!(second, 0);
            assert_ne!(first, second);
            assert!(CLIENTS
                .lock()
                .unwrap()
                .pending
                .iter()
                .any(|(key, _)| *key == second));
            SEEN.with(|v| v.borrow_mut().clear());
            SHChangeNotify(2, 0x1001, b"C:\\one\0".as_ptr().cast(), null());
            SEEN.with(|v| assert_eq!(v.borrow().len(), 1));
            assert_eq!(SHChangeNotifyDeregister(second), TRUE);
            let third = register();
            let fourth = register();
            assert_ne!(third, 0);
            assert_ne!(fourth, 0);
            deregister_window(std::ptr::null_mut());
            assert!(active().contains(third));
            deregister_window(hwnd);
            assert_eq!(SHChangeNotifyDeregister(third), FALSE);
            assert_eq!(SHChangeNotifyDeregister(fourth), FALSE);
            SHChangeNotifyRegisterThread(1);
            let clients = CLIENTS.lock().unwrap();
            assert!(clients.pending.is_empty());
            assert!(!clients.entries.contains_key(&second));
            drop(clients);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }

    #[test]
    fn delivery_copies_watch_roots_filters_both_rename_paths_and_permits_reentry() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            SEEN.with(|v| v.borrow_mut().clear());
            let create: Worker =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 278).unwrap());
            let proc = crate::user32::register_typed_host_wndproc(wndproc);
            let hwnd = create(proc, -3isize as HWND, 0, 0, 0, 0);
            assert!(!hwnd.is_null());
            let mut root =
                super::super::build_pidl_bytes_for_path(r"C:\watch", true, 0, 0x10).unwrap();
            let mut raw = [0x5au8; 17];
            let entry = raw.as_mut_ptr().add(1);
            entry.cast::<*const u8>().write_unaligned(root.as_ptr());
            entry.add(8).cast::<BOOL>().write_unaligned(FALSE);
            let p = entry.cast();
            assert_eq!(SHChangeNotifyRegister(hwnd, 2, 3, OLD, 0, p), 0);
            assert_eq!(SHChangeNotifyRegister(hwnd, 1, 3, OLD, 1, p), 0);
            assert_eq!(SHChangeNotifyRegister(hwnd, 2, 3, OLD, 1, null()), 0);
            let old = SHChangeNotifyRegister(hwnd, 2, 3, OLD, 1, p);
            assert_ne!(old, 0);
            let drive = super::super::build_pidl_bytes_for_path(r"C:\", true, 0, 0x10).unwrap();
            assert_eq!(
                SHChangeNotifySuspendResume(TRUE, root.as_ptr(), FALSE, 1),
                FALSE
            );
            assert_eq!(
                SHChangeNotifySuspendResume(TRUE, drive.as_ptr(), FALSE, 0),
                FALSE
            );
            assert_eq!(
                SHChangeNotifySuspendResume(TRUE, drive.as_ptr(), TRUE, 0),
                TRUE
            );
            SHChangeNotify(2, 0x1001, b"C:\\watch\\child\0".as_ptr().cast(), null());
            SEEN.with(|v| assert!(v.borrow().is_empty()));
            assert_eq!(
                SHChangeNotifySuspendResume(FALSE, drive.as_ptr(), TRUE, 0),
                TRUE
            );
            entry.add(8).cast::<BOOL>().write_unaligned(TRUE);
            let new = nt_register(hwnd, 2, 3, NEW, 1, p);
            assert_ne!(new, 0);
            assert_ne!(old, new);
            assert_eq!(SHChangeNotifyUpdateEntryList(0, 0, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SHChangeNotifyUpdateEntryList(old, 1, 1, u32::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_PROC_NOT_FOUND);
            // Both the old and new clients still receive their original
            // event sets below, including a reentrant deregistration.
            root.fill(0xff);
            REMOVE.with(|id| id.set(new));
            let desc = crate::strings::to_wide_z(r"C:\watch\sub\child");
            SHChangeNotify(4, 0x1005, desc.as_ptr().cast(), null());
            SHChangeNotify(2, 0x1005, desc.as_ptr().cast(), null());
            SHChangeNotify(2, 0x1005, desc.as_ptr().cast(), null());
            assert_eq!(SHChangeNotifyDeregister(new), FALSE);
            SHChangeNotify(
                1,
                0x1001,
                b"C:\\else\\from\0".as_ptr().cast(),
                b"C:\\WATCH\\to\0".as_ptr().cast(),
            );
            SEEN.with(|v| {
                assert_eq!(
                    *v.borrow(),
                    vec![
                        Notice(NEW, 2, [Some(r"C:\watch\sub\child".into()), None]),
                        Notice(
                            OLD,
                            1,
                            [Some(r"C:\else\from".into()), Some(r"C:\WATCH\to".into())]
                        )
                    ]
                )
            });
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            assert_eq!(SHChangeNotifyDeregister(old), FALSE);
            assert_eq!(SHChangeNotifyRegister(hwnd, 2, 3, OLD, 1, p), 0);
        }
    }
}
