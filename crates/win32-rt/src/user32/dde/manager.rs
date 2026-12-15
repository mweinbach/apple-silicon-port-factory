//! DDEML instances, HSZ atoms and HDDEDATA ownership. Adapted from Wine
//! 12.0-rc2 dlls/user32/dde_misc.c and dde_private.h, Copyright 1997
//! Alexandre Julliard and Len White, 1999 Keith Matthews, 2000 Corel,
//! 2001 Eric Pouech and 2003-2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The guest instance ID belongs to its creating Win32 thread. Local atoms
//! back string handles. A data handle is a movable HGLOBAL with the two WORD
//! header fields used by Wine and a separately tracked payload length. No
//! instance lock is held across a window procedure or a DDE callback.

use super::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock, GMEM_DDESHARE};
use crate::kernel32::{memory::GlobalReAlloc, process, string::lstrcmpiW};
use crate::misc::win32u;
use crate::types::{BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use crate::user32::{guest, message};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(super) mod conversation;

const CP_WINANSI: i32 = 1004;
const CP_WINUNICODE: i32 = 1200;
const APPCLASS_MONITOR: u32 = 1;
const MF_ERRORS: u32 = 0x1000_0000;
const APPCMD_CLIENTONLY: u32 = 0x10;
const APPCMD_FILTERINITS: u32 = 0x20;
const CBF_FAIL_ALLSVRXACTIONS: u32 = 0x0003_f000;
const CBF_SKIP_ALLNOTIFICATIONS: u32 = 0x003c_0000;
const DMLERR_BUSY: u32 = 0x4001;
const DMLERR_DLL_USAGE: u32 = 0x4004;
const DMLERR_INVALIDPARAMETER: u32 = 0x4006;
const DMLERR_LOW_MEMORY: u32 = 0x4007;
const DMLERR_MEMORY_ERROR: u32 = 0x4008;
const HDATA_APPOWNED: u32 = 1;
const GMEM_MOVEABLE: u32 = 2;
const GMEM_ZEROINIT: u32 = 0x40;
const DATA_FLAGS: u32 = GMEM_MOVEABLE | GMEM_DDESHARE | GMEM_ZEROINIT;
const HEADER: usize = 4;
// Keep an unchecked length or offset from forcing a multi-gigabyte
// allocation in the host. This is a per-object runtime resource limit.
const MAX_OBJECT: u32 = 256 * 1024 * 1024;

// DDEML guest initializers only accept a guest address. Internal services
// are private Rust callbacks and only receive the instance, message, format
// and two HSZ atoms, never guest payload pointers or raw command buffers.
type Service = fn(u32, u32, u32, usize, usize) -> usize;

#[derive(Clone, Copy)]
enum Callback {
    Guest(usize),
    Service(Service),
}

struct Instance {
    server: usize,
    tid: u32,
    callback: Callback,
    hwnd: usize,
    callbacks: u32,
    closing: bool,
    borrowed: HashMap<u16, u32>,
    unicode: bool,
    flags: u32,
    error: u32,
    strings: HashMap<u16, u32>,
}

fn client_only(flags: u32) -> bool {
    flags & (APPCLASS_MONITOR | APPCMD_CLIENTONLY) != 0
        || flags & CBF_FAIL_ALLSVRXACTIONS == CBF_FAIL_ALLSVRXACTIONS
}

#[derive(Clone, Copy)]
struct Data {
    owner: u32,
    size: u32,
    format: u16,
    app_owned: bool,
    accesses: u32,
    read_only: bool,
    borrowed: bool,
}

impl Data {
    fn header(self) -> [u16; 2] {
        [self.format, u16::from(self.app_owned)]
    }

    /// Callers must balance a successful lock with one GlobalUnlock.
    unsafe fn lock(self, handle: usize) -> Option<*mut u8> {
        let h = handle as HANDLE;
        let bytes = HEADER + self.size as usize;
        if GlobalSize(h) < bytes {
            return None;
        }
        let addr = GlobalLock(h).cast::<u8>();
        if addr.is_null() {
            return None;
        }
        if !guest::valid(addr as usize, bytes, true)
            || addr.cast::<[u16; 2]>().read_unaligned() != self.header()
        {
            GlobalUnlock(h);
            return None;
        }
        Some(addr.add(HEADER))
    }
}

#[derive(Default)]
struct Store {
    hub: conversation::Hub,
    next_id: u32,
    instances: HashMap<u32, Instance>,
    data: HashMap<usize, Data>,
}

fn store() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

impl Store {
    fn owned(&self, id: u32) -> bool {
        self.instances
            .get(&id)
            .is_some_and(|i| i.tid == crate::teb::thread_id())
    }

    /// Invalid instance IDs cannot identify a single recipient. As in
    /// DDEML, report the error to all instances on the calling thread.
    fn fail(&mut self, id: u32, error: u32) {
        if self.owned(id) {
            self.instances.get_mut(&id).unwrap().error = error;
        } else {
            let tid = crate::teb::thread_id();
            for i in self.instances.values_mut().filter(|i| i.tid == tid) {
                i.error = error;
            }
        }
    }

    fn instance(&mut self, id: u32) -> Option<&mut Instance> {
        if !self.owned(id) {
            self.fail(id, DMLERR_INVALIDPARAMETER);
            return None;
        }
        self.instances.get_mut(&id)
    }

    fn current_data(&mut self, h: usize) -> Option<Data> {
        let data = self.data.get(&h).copied();
        if data.is_some_and(|d| self.owned(d.owner)) {
            data
        } else {
            self.fail(0, DMLERR_INVALIDPARAMETER);
            None
        }
    }
}

pub(crate) fn initialize_service(handler: Service, flags: u32) -> Result<u32, u32> {
    let mut id = 0;
    let error = unsafe { initialize(&mut id, Callback::Service(handler), flags, 0, true) };
    if error == 0 {
        Ok(id)
    } else {
        Err(error)
    }
}

unsafe fn initialize(
    out: *mut u32,
    callback: Callback,
    flags: u32,
    reserved: u32,
    unicode: bool,
) -> u32 {
    if !guest::valid(out as usize, 4, true)
        || matches!(callback, Callback::Guest(0))
        || reserved != 0
    {
        return DMLERR_INVALIDPARAMETER;
    }
    if flags & APPCLASS_MONITOR != 0 {
        if flags != (APPCLASS_MONITOR | MF_ERRORS) || !matches!(callback, Callback::Guest(_)) {
            return DMLERR_DLL_USAGE;
        }
    } else if flags
        & !(APPCMD_CLIENTONLY
            | APPCMD_FILTERINITS
            | CBF_FAIL_ALLSVRXACTIONS
            | CBF_SKIP_ALLNOTIFICATIONS)
        != 0
    {
        return DMLERR_INVALIDPARAMETER;
    }
    let id = out.read_unaligned();
    let tid = crate::teb::thread_id();
    if id != 0 {
        let mut s = store();
        let Some(inst) = s.instance(id) else {
            return DMLERR_INVALIDPARAMETER;
        };
        if inst.closing
            || !matches!((callback, inst.callback), (Callback::Guest(a), Callback::Guest(b)) if a == b)
            || unicode != inst.unicode
            || client_only(flags) != client_only(inst.flags)
            || (flags ^ inst.flags) & APPCLASS_MONITOR != 0
            || !win32u::update_dde_client(inst.server, id, flags)
        {
            inst.error = DMLERR_INVALIDPARAMETER;
            return DMLERR_INVALIDPARAMETER;
        }
        inst.flags = flags;
        inst.error = 0;
        return 0;
    }
    message::current_queue();
    let Some(hwnd) = conversation::event_window(unicode) else {
        return DMLERR_MEMORY_ERROR;
    };
    if !guest::valid(out as usize, 4, true) {
        crate::user32::window::DestroyWindow(hwnd as _);
        return DMLERR_INVALIDPARAMETER;
    }
    let mut s = store();
    let Some(id) = s.next_id.checked_add(1) else {
        drop(s);
        crate::user32::window::DestroyWindow(hwnd as _);
        return DMLERR_LOW_MEMORY;
    };
    let flags = flags | APPCMD_FILTERINITS;
    let Some(server) = win32u::register_dde_client(hwnd, id, flags) else {
        drop(s);
        crate::user32::window::DestroyWindow(hwnd as _);
        return DMLERR_LOW_MEMORY;
    };
    s.next_id = id;
    s.instances.insert(
        id,
        Instance {
            server,
            tid,
            callback,
            hwnd,
            callbacks: 0,
            closing: false,
            borrowed: HashMap::new(),
            unicode,
            flags,
            error: 0,
            strings: HashMap::new(),
        },
    );
    out.write_unaligned(id);
    0
}

pub unsafe extern "win64" fn DdeInitializeA(
    id: *mut u32,
    callback: usize,
    flags: u32,
    reserved: u32,
) -> u32 {
    initialize(id, Callback::Guest(callback), flags, reserved, false)
}

pub unsafe extern "win64" fn DdeInitializeW(
    id: *mut u32,
    callback: usize,
    flags: u32,
    reserved: u32,
) -> u32 {
    initialize(id, Callback::Guest(callback), flags, reserved, true)
}

pub unsafe extern "win64" fn DdeGetLastError(id: u32) -> u32 {
    let mut s = store();
    if !s.owned(id) {
        return DMLERR_INVALIDPARAMETER;
    }
    std::mem::take(&mut s.instances.get_mut(&id).unwrap().error)
}

pub unsafe extern "win64" fn DdeUninitialize(id: u32) -> BOOL {
    let mut s = store();
    let Some(i) = s.instance(id) else {
        return FALSE;
    };
    if i.closing || i.callbacks > 0 {
        i.error = conversation::DMLERR_REENTRANCY;
        return FALSE;
    }
    if s.data.values().any(|d| d.owner == id && d.accesses != 0) {
        s.fail(id, DMLERR_BUSY);
        return FALSE;
    }
    s.instances.get_mut(&id).unwrap().closing = true;
    drop(s);
    conversation::close(id);
    let mut s = store();
    let inst = s.instances.remove(&id).unwrap();
    let handles: Vec<_> = s
        .data
        .iter()
        .filter(|(_, d)| d.owner == id)
        .map(|(&h, _)| h)
        .collect();
    for h in &handles {
        s.data.remove(h);
    }
    drop(s);
    if crate::user32::window::exists(inst.hwnd) {
        crate::user32::window::DestroyWindow(inst.hwnd as _);
    }
    for h in handles {
        GlobalFree(h as HANDLE);
    }
    for (atom, refs) in inst.strings {
        for _ in 0..refs {
            process::DeleteAtom(atom);
        }
    }
    TRUE
}

fn codepage(cp: i32, wide: bool) -> Option<bool> {
    match cp {
        0 => Some(wide),
        CP_WINANSI => Some(false),
        CP_WINUNICODE => Some(true),
        _ => None,
    }
}

unsafe fn atom_name(handle: usize) -> Option<Vec<u16>> {
    let atom = u16::try_from(handle).ok()?;
    if atom == 0 {
        return None;
    }
    let mut buf = vec![0u16; 256];
    let len = process::GetAtomNameW(atom, buf.as_mut_ptr(), buf.len() as i32);
    if len == 0 {
        return None;
    }
    buf.truncate(len as usize + 1);
    Some(buf)
}

unsafe fn string_handle(id: u32, ptr: *const u8, cp: i32, wide: bool) -> usize {
    let mut s = store();
    let Some(inst) = s.instance(id) else { return 0 };
    let Some(unicode) = codepage(cp, wide) else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    };
    let Some(text) = guest::text(ptr, !unicode, if unicode { 256 } else { 766 }) else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    };
    let value = crate::strings::to_wide_z(&text);
    if value.len() <= 1 || value.len() > 256 {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    }
    let atom = process::AddAtomW(value.as_ptr());
    if atom == 0 {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    }
    let count = inst.strings.entry(atom).or_default();
    let Some(next) = count.checked_add(1) else {
        process::DeleteAtom(atom);
        inst.error = DMLERR_LOW_MEMORY;
        return 0;
    };
    *count = next;
    atom as usize
}

pub unsafe extern "win64" fn DdeCreateStringHandleA(id: u32, name: LPCSTR, cp: i32) -> usize {
    string_handle(id, name.cast(), cp, false)
}

pub unsafe extern "win64" fn DdeCreateStringHandleW(id: u32, name: LPCWSTR, cp: i32) -> usize {
    string_handle(id, name.cast(), cp, true)
}

pub unsafe extern "win64" fn DdeKeepStringHandle(id: u32, handle: usize) -> BOOL {
    let mut s = store();
    if s.instance(id).is_none() {
        return FALSE;
    }
    if !s.can_use(id, handle) {
        s.fail(id, DMLERR_INVALIDPARAMETER);
        return FALSE;
    }
    let inst = s.instances.get_mut(&id).unwrap();
    let count = inst.strings.entry(handle as u16).or_default();
    let Some(text) = atom_name(handle) else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return FALSE;
    };
    if *count == u32::MAX || process::AddAtomW(text.as_ptr()) as usize != handle {
        inst.error = DMLERR_LOW_MEMORY;
        return FALSE;
    }
    *count += 1;
    TRUE
}

pub unsafe extern "win64" fn DdeFreeStringHandle(id: u32, handle: usize) -> BOOL {
    let mut s = store();
    let Some(inst) = s.instance(id) else {
        return FALSE;
    };
    let Some(count) = u16::try_from(handle)
        .ok()
        .and_then(|h| inst.strings.get_mut(&h))
    else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return FALSE;
    };
    *count -= 1;
    if *count == 0 {
        inst.strings.remove(&(handle as u16));
    }
    (process::DeleteAtom(handle as u16) == 0) as BOOL
}

unsafe fn query(id: u32, handle: usize, dst: *mut u8, max: u32, cp: i32, wide: bool) -> u32 {
    let mut s = store();
    let Some(inst) = s.instance(id) else { return 0 };
    let Some(unicode) = codepage(cp, wide) else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    };
    let name = if handle == 0 {
        vec![0u16]
    } else if let Some(name) = atom_name(handle) {
        name
    } else {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    };
    let cap = max as usize;
    if dst.is_null() {
        return if handle == 0 {
            1
        } else if unicode {
            (name.len() - 1) as u32
        } else {
            String::from_utf16_lossy(&name[..name.len() - 1]).len() as u32
        };
    }
    if cap == 0 {
        inst.error = DMLERR_INVALIDPARAMETER;
        return 0;
    }
    let written = if unicode {
        let n = (name.len() - 1).min(cap - 1);
        if !guest::valid(dst as usize, 2 * (n + 1), true) {
            inst.error = DMLERR_INVALIDPARAMETER;
            return 0;
        }
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), dst, 2 * n);
        dst.cast::<u16>().add(n).write_unaligned(0);
        n
    } else {
        let text = String::from_utf16_lossy(&name[..name.len() - 1]);
        let mut n = text.len().min(cap - 1);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        if !guest::valid(dst as usize, n + 1, true) {
            inst.error = DMLERR_INVALIDPARAMETER;
            return 0;
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), dst, n);
        dst.add(n).write(0);
        n
    };
    if handle == 0 {
        1
    } else {
        written as u32
    }
}

pub unsafe extern "win64" fn DdeQueryStringA(
    id: u32,
    handle: usize,
    dst: LPSTR,
    max: u32,
    cp: i32,
) -> u32 {
    query(id, handle, dst.cast(), max, cp, false)
}

pub unsafe extern "win64" fn DdeQueryStringW(
    id: u32,
    handle: usize,
    dst: LPWSTR,
    max: u32,
    cp: i32,
) -> u32 {
    query(id, handle, dst.cast(), max, cp, true)
}

pub unsafe extern "win64" fn DdeCmpStringHandles(first: usize, second: usize) -> i32 {
    match (atom_name(first), atom_name(second)) {
        (None, None) => 0,
        (Some(_), None) => 1,
        (None, Some(_)) => -1,
        (Some(a), Some(b)) => lstrcmpiW(a.as_ptr(), b.as_ptr()).signum(),
    }
}

fn object_size(count: u32, offset: u32) -> Result<u32, u32> {
    let end = count.checked_add(offset).ok_or(DMLERR_INVALIDPARAMETER)?;
    if end > MAX_OBJECT {
        return Err(DMLERR_LOW_MEMORY);
    }
    Ok(end)
}

// USER32 SetLastDDEMLError (26100.712 RVA 0x38854). Keep the error on
// the originating instance and release the store before entering monitors.
fn data_error(mut s: MutexGuard<'_, Store>, id: u32, error: u32) -> usize {
    let inst = s.instances.get_mut(&id).unwrap();
    inst.error = error;
    if inst.flags & APPCLASS_MONITOR != 0 || inst.closing {
        return 0;
    }
    let tid = i64::from(inst.tid as i32);
    drop(s);
    let mut payload = [0u8; 24];
    payload[..4].copy_from_slice(&24u32.to_le_bytes());
    payload[4..8].copy_from_slice(&error.to_le_bytes());
    payload[8..12].copy_from_slice(&unsafe { crate::kernel32::time::GetTickCount() }.to_le_bytes());
    payload[16..].copy_from_slice(&tid.to_le_bytes());
    let _ = win32u::dispatch_dde_error(payload);
    0
}

pub unsafe extern "win64" fn DdeCreateDataHandle(
    id: u32,
    src: *const u8,
    count: u32,
    offset: u32,
    _item: usize,
    format: u32,
    flags: u32,
) -> usize {
    let mut s = store();
    if s.instance(id).is_none() {
        return 0;
    }
    if flags & !HDATA_APPOWNED != 0
        || (!src.is_null() && count > 0 && !guest::valid(src as usize, count as usize, false))
    {
        return data_error(s, id, DMLERR_INVALIDPARAMETER);
    }
    let size = match object_size(count, offset) {
        Ok(size) => size,
        Err(error) => return data_error(s, id, error),
    };
    let data = Data {
        owner: id,
        size,
        format: format as u16,
        app_owned: flags == HDATA_APPOWNED,
        accesses: 0,
        read_only: false,
        borrowed: false,
    };
    let h = GlobalAlloc(DATA_FLAGS, HEADER + size as usize);
    if h.is_null() {
        return data_error(s, id, DMLERR_LOW_MEMORY);
    }
    let ptr = GlobalLock(h).cast::<u8>();
    if ptr.is_null() {
        GlobalFree(h);
        return data_error(s, id, DMLERR_MEMORY_ERROR);
    }
    ptr.cast::<[u16; 2]>().write_unaligned(data.header());
    if !src.is_null() && count != 0 {
        std::ptr::copy_nonoverlapping(src, ptr.add(HEADER + offset as usize), count as usize);
    }
    GlobalUnlock(h);
    s.data.insert(h as usize, data);
    h as usize
}

pub unsafe extern "win64" fn DdeAddData(
    handle: usize,
    src: *const u8,
    count: u32,
    offset: u32,
) -> usize {
    let mut s = store();
    let Some(mut d) = s.current_data(handle) else {
        return 0;
    };
    if d.read_only
        || d.borrowed
        || d.accesses != 0
        || (count > 0 && !guest::valid(src as usize, count as usize, false))
    {
        s.fail(d.owner, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    let end = match object_size(count, offset) {
        Ok(size) => size,
        Err(error) => {
            s.fail(d.owner, error);
            return 0;
        }
    };
    let mut h = handle as HANDLE;
    let Some(mut ptr) = d.lock(handle) else {
        s.fail(d.owner, DMLERR_MEMORY_ERROR);
        return 0;
    };
    let mut captured = Vec::new();
    let mut source = src;
    if end > d.size {
        // Snapshot an alias of the old block before a moving reallocation.
        let start = ptr as usize - HEADER;
        let stop = ptr as usize + d.size as usize;
        if (src as usize) < stop && (src as usize).saturating_add(count as usize) > start {
            if (src as usize) < start || (src as usize).saturating_add(count as usize) > stop {
                GlobalUnlock(h);
                s.fail(d.owner, DMLERR_INVALIDPARAMETER);
                return 0;
            }
            if captured.try_reserve_exact(count as usize).is_err() {
                GlobalUnlock(h);
                s.fail(d.owner, DMLERR_LOW_MEMORY);
                return 0;
            }
            captured.extend_from_slice(std::slice::from_raw_parts(src, count as usize));
            source = captured.as_ptr();
        }
        GlobalUnlock(h);
        h = GlobalReAlloc(h, HEADER + end as usize, DATA_FLAGS);
        if h.is_null() {
            s.fail(d.owner, DMLERR_LOW_MEMORY);
            return 0;
        }
        d.size = end;
        s.data.remove(&handle);
        s.data.insert(h as usize, d);
        let Some(new_ptr) = d.lock(h as usize) else {
            s.fail(d.owner, DMLERR_MEMORY_ERROR);
            return 0;
        };
        ptr = new_ptr;
    }
    if count != 0 {
        std::ptr::copy(source, ptr.add(offset as usize), count as usize);
    }
    GlobalUnlock(h);
    h as usize
}

pub unsafe extern "win64" fn DdeGetData(handle: usize, dst: *mut u8, cap: u32, offset: u32) -> u32 {
    let mut s = store();
    let Some(data) = s.current_data(handle) else {
        return 0;
    };
    if dst.is_null() {
        return data.size;
    }
    let n = cap.min(data.size.saturating_sub(offset));
    if n == 0 {
        return 0;
    }
    if !guest::valid(dst as usize, n as usize, true) {
        s.fail(data.owner, DMLERR_INVALIDPARAMETER);
        return 0;
    }
    let Some(ptr) = data.lock(handle) else {
        s.fail(data.owner, DMLERR_MEMORY_ERROR);
        return 0;
    };
    std::ptr::copy(ptr.add(offset as usize), dst, n as usize);
    GlobalUnlock(handle as HANDLE);
    n
}

pub unsafe extern "win64" fn DdeAccessData(handle: usize, size: *mut u32) -> *mut u8 {
    let mut s = store();
    let Some(data) = s.current_data(handle) else {
        return null_mut();
    };
    if !size.is_null() && !guest::valid(size as usize, 4, true) {
        s.fail(data.owner, DMLERR_INVALIDPARAMETER);
        return null_mut();
    }
    // Global memory lock counts are one byte wide.
    if data.accesses >= 0xfe {
        s.fail(data.owner, DMLERR_BUSY);
        return null_mut();
    }
    let Some(ptr) = data.lock(handle) else {
        s.fail(data.owner, DMLERR_MEMORY_ERROR);
        return null_mut();
    };
    s.data.get_mut(&handle).unwrap().accesses += 1;
    if !size.is_null() {
        size.write_unaligned(data.size);
    }
    ptr
}

pub unsafe extern "win64" fn DdeUnaccessData(handle: usize) -> BOOL {
    let mut s = store();
    let Some(data) = s.current_data(handle) else {
        return FALSE;
    };
    if data.accesses == 0 {
        s.fail(data.owner, DMLERR_INVALIDPARAMETER);
        return FALSE;
    }
    s.data.get_mut(&handle).unwrap().accesses -= 1;
    // GlobalUnlock returns FALSE on the successful final unlock.
    GlobalUnlock(handle as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn DdeFreeDataHandle(handle: usize) -> BOOL {
    // A DDEML success token is not an HGLOBAL.
    if handle == 1 {
        return TRUE;
    }
    let mut s = store();
    let Some(data) = s.current_data(handle) else {
        return FALSE;
    };
    if data.borrowed || data.accesses != 0 {
        s.fail(data.owner, DMLERR_BUSY);
        return FALSE;
    }
    if !GlobalFree(handle as HANDLE).is_null() {
        s.fail(data.owner, DMLERR_MEMORY_ERROR);
        return FALSE;
    }
    s.data.remove(&handle);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    unsafe extern "win64" fn idle(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        0
    }

    #[test]
    fn dde_exports_have_expected_native_implementations() {
        let _: unsafe extern "win64" fn(*mut u32, usize, u32, u32) -> u32 = DdeInitializeA;
        let _: unsafe extern "win64" fn(u32, *const u8, u32, u32, usize, u32, u32) -> usize =
            DdeCreateDataHandle;
        let _: unsafe extern "win64" fn(u32, usize, LPWSTR, u32, i32) -> u32 = DdeQueryStringW;
        for (name, address) in [
            ("DdeInitializeA", DdeInitializeA as *const ()),
            ("DdeInitializeW", DdeInitializeW as *const ()),
            ("DdeUninitialize", DdeUninitialize as *const ()),
            ("DdeGetLastError", DdeGetLastError as *const ()),
            (
                "DdeCreateStringHandleA",
                DdeCreateStringHandleA as *const (),
            ),
            (
                "DdeCreateStringHandleW",
                DdeCreateStringHandleW as *const (),
            ),
            ("DdeFreeStringHandle", DdeFreeStringHandle as *const ()),
            ("DdeKeepStringHandle", DdeKeepStringHandle as *const ()),
            ("DdeQueryStringA", DdeQueryStringA as *const ()),
            ("DdeQueryStringW", DdeQueryStringW as *const ()),
            ("DdeCmpStringHandles", DdeCmpStringHandles as *const ()),
            ("DdeCreateDataHandle", DdeCreateDataHandle as *const ()),
            ("DdeAddData", DdeAddData as *const ()),
            ("DdeAccessData", DdeAccessData as *const ()),
            ("DdeUnaccessData", DdeUnaccessData as *const ()),
            ("DdeGetData", DdeGetData as *const ()),
            ("DdeFreeDataHandle", DdeFreeDataHandle as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(address), "{name}");
        }
    }

    #[test]
    fn dde_local_atoms_code_page_override_and_thread_ownership() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut buf = [0xffu8, 0, 0, 0, 0, 0xff];
            let id_ptr = buf.as_mut_ptr().add(1).cast::<u32>();
            let callback = idle as *const () as usize;
            assert_eq!(
                DdeInitializeW(id_ptr, callback, 0, 1),
                DMLERR_INVALIDPARAMETER
            );
            assert_eq!(DdeInitializeW(id_ptr, callback, 1, 0), DMLERR_DLL_USAGE);
            assert_eq!(DdeInitializeW(id_ptr, callback, APPCMD_CLIENTONLY, 0), 0);
            let id = id_ptr.read_unaligned();
            assert_ne!(id, 0);
            assert_eq!((buf[0], buf[5]), (0xff, 0xff));
            assert_eq!(DdeInitializeW(id_ptr, callback, APPCMD_CLIENTONLY, 0), 0);
            assert_eq!(id_ptr.read_unaligned(), id);
            assert_eq!(
                DdeInitializeA(id_ptr, callback, 0, 0),
                DMLERR_INVALIDPARAMETER
            );
            assert_eq!(DdeGetLastError(id), DMLERR_INVALIDPARAMETER);
            assert_eq!(DdeGetLastError(id), 0);

            let name = to_wide_z("DdeLocalAtom");
            let atom = DdeCreateStringHandleA(id, name.as_ptr().cast(), CP_WINUNICODE);
            assert!(atom >= 0xc000);
            assert_eq!(process::FindAtomW(name.as_ptr()) as usize, atom);
            assert_eq!(process::GlobalFindAtomW(name.as_ptr()), 0);
            let again = DdeCreateStringHandleW(id, b"ddelocalatom\0".as_ptr().cast(), CP_WINANSI);
            assert_eq!(again, atom);
            assert_eq!(DdeCmpStringHandles(atom, again), 0);
            let second = DdeCreateStringHandleW(id, to_wide_z("DdeLocalB").as_ptr(), 0);
            assert_eq!(DdeCmpStringHandles(atom, second), -1);
            assert_eq!(DdeCmpStringHandles(second, atom), 1);
            assert_eq!(DdeCmpStringHandles(0, atom), -1);
            assert_eq!(DdeQueryStringW(id, atom, null_mut(), 0, 0), 12);
            let mut out = [0xacu8; 10];
            let odd = out.as_mut_ptr().add(1);
            assert_eq!(DdeQueryStringA(id, atom, odd.cast(), 4, CP_WINUNICODE), 3);
            assert_eq!(&out, b"\xacD\0d\0e\0\0\0\xac");
            assert_eq!(DdeQueryStringW(id, atom, odd.cast(), 5, CP_WINANSI), 4);
            assert_eq!(&out[1..6], b"DdeL\0");
            assert_eq!(DdeQueryStringA(id, 0, odd.cast(), 1, 0), 1);
            assert_eq!(out[1], 0);
            assert_eq!(DdeQueryStringW(id, atom, odd.cast(), 5, 999), 0);
            assert_eq!(DdeGetLastError(id), DMLERR_INVALIDPARAMETER);

            assert_eq!(DdeKeepStringHandle(id, atom), TRUE);
            assert_eq!(DdeFreeStringHandle(id, atom), TRUE);
            assert_eq!(DdeFreeStringHandle(id, atom), TRUE);
            assert_eq!(process::FindAtomW(name.as_ptr()) as usize, atom);
            std::thread::spawn(move || {
                assert_eq!(DdeFreeStringHandle(id, atom), FALSE);
                assert_eq!(DdeUninitialize(id), FALSE);
                assert_eq!(DdeGetLastError(id), DMLERR_INVALIDPARAMETER);
            })
            .join()
            .unwrap();
            assert_eq!(DdeGetLastError(id), 0);
            assert_eq!(DdeFreeStringHandle(id, atom), TRUE);
            assert_eq!(process::FindAtomW(name.as_ptr()), 0);
            assert_eq!(DdeFreeStringHandle(id, atom), FALSE);
            assert_eq!(DdeUninitialize(id), TRUE);
            assert_eq!(DdeUninitialize(id), FALSE);
            assert_eq!(process::FindAtomW(to_wide_z("DdeLocalB").as_ptr()), 0);
        }
    }

    #[test]
    fn dde_payload_locks_bounds_growth_and_cleanup() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut id = 0;
            assert_eq!(DdeInitializeA(&mut id, idle as *const () as usize, 0, 0), 0);
            assert_eq!(DdeCreateDataHandle(id, null(), 1, u32::MAX, 0, 1, 0), 0);
            assert_eq!(DdeGetLastError(id), DMLERR_INVALIDPARAMETER);
            assert_eq!(
                DdeCreateDataHandle(id, null(), MAX_OBJECT + 1, 0, 0, 1, 0),
                0
            );
            assert_eq!(DdeGetLastError(id), DMLERR_LOW_MEMORY);
            let h = DdeCreateDataHandle(id, b"abcd".as_ptr(), 4, 1, 0, 13, HDATA_APPOWNED);
            assert_ne!(h, 0);
            assert_eq!(GlobalSize(h as HANDLE), HEADER + 5);
            let mut size = [0xafu8; 6];
            let odd = size.as_mut_ptr().add(1).cast::<u32>();
            let p = DdeAccessData(h, odd);
            assert!(!p.is_null());
            assert_eq!(odd.read_unaligned(), 5);
            assert_eq!((size[0], size[5]), (0xaf, 0xaf));
            assert_eq!(p.sub(4).cast::<[u16; 2]>().read_unaligned(), [13, 1]);
            assert_eq!(p.cast::<[u8; 5]>().read_unaligned(), *b"\0abcd");
            assert_eq!(DdeAccessData(h, null_mut()), p);
            assert_eq!(DdeUnaccessData(h), TRUE);
            p.add(1).write(b'A');
            assert_eq!(DdeAddData(h, b"!".as_ptr(), 1, 5), 0);
            assert_eq!(DdeFreeDataHandle(h), FALSE);
            assert_eq!(DdeUninitialize(id), FALSE);
            assert_eq!(DdeGetLastError(id), DMLERR_BUSY);
            assert_eq!(DdeUnaccessData(h), TRUE);
            assert_eq!(DdeUnaccessData(h), FALSE);
            assert_eq!(DdeGetLastError(id), DMLERR_INVALIDPARAMETER);

            // An overlap in the old block must survive a moving reallocation.
            let grown = DdeAddData(h, p.add(1), 4, 5);
            assert_ne!(grown, 0);
            assert_eq!(DdeGetData(grown, null_mut(), 1, 3), 9);
            let mut out = [0x88u8; 10];
            assert_eq!(DdeGetData(grown, out.as_mut_ptr().add(1), 30, 1), 8);
            assert_eq!(&out, b"\x88AbcdAbcd\x88");
            assert_eq!(DdeGetData(grown, out.as_mut_ptr(), u32::MAX, u32::MAX), 0);
            assert_eq!(DdeAddData(grown, null(), 1, 3), 0);
            assert_eq!(DdeFreeDataHandle(grown), TRUE);
            assert_eq!(DdeFreeDataHandle(grown), FALSE);
            assert_eq!(DdeFreeDataHandle(1), TRUE);
            let empty = DdeCreateDataHandle(id, null(), 0, 0, 0, 1, 0);
            assert_ne!(empty, 0);
            assert_eq!(DdeGetData(empty, null_mut(), 0, 0), 0);
            assert_eq!(DdeUninitialize(id), TRUE);
            assert_eq!(DdeAccessData(empty, null_mut()), null_mut());
        }
    }
}
