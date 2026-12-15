//! SHLWAPI COM and shared-section helpers adapted from Wine 12.0-rc2.
//! dlls/kernelbase/main.c, Copyright 2016 Michael Müller, 2017 Andrey Gusev.
//! dlls/shlwapi/ordinal.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001-2003 Jon Griffiths.
//! dlls/shlwapi/regstream.c, Copyright 1999 Juergen Schmied, 2002 Jon Griffiths.
//! dlls/shlwapi/istream.c, Copyright 2002 Jon Griffiths.
//! dlls/shell32/pidl.c, Copyright 1998 Juergen Schmied.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod formats;
pub(super) use formats::RegisterDefaultAcceptHeaders;

use crate::com::{self, guid, ComObj, ComPtr, Guid};
use crate::kernel32::{file, memory, process, threads};
use crate::misc::coml2::STATSTG;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HANDLE, HRESULT, HWND, INVALID_HANDLE_VALUE, LPCVOID, LPVOID, S_OK, TRUE,
};
use std::ptr::{self, null, null_mut};
use std::sync::atomic::AtomicU32;
use std::sync::{Mutex, OnceLock};

// An accessible page can contain a much shorter guest heap allocation.
// Check both limits when the caller supplied an allocation base.
pub(super) unsafe fn valid_buffer<T>(p: *const T, bytes: usize, write: bool) -> bool {
    bytes == 0
        || (!p.is_null()
            && memory::inaccessible(p as usize, bytes, write).is_none()
            && !crate::heap::size(p.cast_mut().cast()).is_some_and(|n| n < bytes))
}

unsafe fn readable<T>(p: *const T) -> bool {
    valid_buffer(p, size_of::<T>(), false)
}

unsafe fn writable<T>(p: *mut T) -> bool {
    valid_buffer(p, size_of::<T>(), true)
}

// QITAB has four bytes of tail padding on Win64. The offset is a byte
// displacement to an embedded interface, not a pointer to that interface.
#[repr(C)]
struct QiTab {
    iid: *const Guid,
    offset: u32,
}
const _: () = assert!(size_of::<QiTab>() == 16);

pub unsafe extern "win64" fn QISearch(
    base: LPVOID,
    table: LPCVOID,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if base.is_null() || !readable(iid) {
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    let first = table.cast::<QiTab>();
    let mut entry = first;
    let mut remaining =
        crate::heap::size(table.cast_mut()).map_or(usize::MAX, |n| n / size_of::<QiTab>());
    let offset = loop {
        if remaining == 0 || !readable(entry) {
            return E_POINTER;
        }
        remaining -= 1;
        let row = entry.read_unaligned();
        if row.iid.is_null() {
            // Wine searches for an explicit entry first, falling back to
            // the controlling interface for an implicit IUnknown.
            if requested == com::IID_IUnknown {
                break first.read_unaligned().offset;
            }
            return E_NOINTERFACE;
        }
        if !readable(row.iid) {
            return E_POINTER;
        }
        if requested == row.iid.read_unaligned() {
            break row.offset;
        }
        entry = entry.wrapping_add(1);
    };
    let Some(address) = (base as usize).checked_add(offset as usize) else {
        return E_POINTER;
    };
    let iface = address as LPVOID;
    if crate::heap::size(base).is_some_and(|n| n < offset as usize + size_of::<usize>())
        || !valid_table(iface, 1)
    {
        return E_POINTER;
    }
    // Publish the result before the potentially re-entrant AddRef. Do not
    // mistake a missing vtable method for a successful reference transfer.
    out.write_unaligned(iface);
    if com::com_call_slot_raw(iface, 1, &[]).is_none() {
        out.write_unaligned(null_mut());
        return E_NOINTERFACE;
    }
    S_OK
}

pub(super) unsafe fn query(obj: LPVOID, iid: &Guid) -> Result<ComPtr, HRESULT> {
    query_interface(obj, iid, false)
}

// Some ordinal helpers proceed only on S_OK, others accept any success code.
unsafe fn query_interface(obj: LPVOID, iid: &Guid, exact: bool) -> Result<ComPtr, HRESULT> {
    if !valid_table(obj, 0) {
        return Err(E_POINTER);
    }
    let mut result = null_mut();
    let hr = com::com_call_qi(obj, iid, &mut result);
    returned_interface(hr, result, exact)
}

unsafe fn returned_interface(hr: HRESULT, result: LPVOID, exact: bool) -> Result<ComPtr, HRESULT> {
    if hr < 0 {
        return Err(hr);
    }
    // A malformed result without even the IUnknown slots cannot be
    // wrapped in ComPtr: releasing it would dereference an invalid table.
    if !result.is_null() && !valid_table(result, 2) {
        return Err(E_POINTER);
    }
    // Balance even a noncanonical successful result with an owned pointer.
    let iface = ComPtr::from_raw(result);
    if exact && hr != S_OK {
        return Err(hr);
    }
    iface.ok_or(E_NOINTERFACE)
}

const OLE_WINDOW: Guid = guid("00000114-0000-0000-c000-000000000046");
const SHELL_VIEW: Guid = guid("000214e3-0000-0000-c000-000000000046");
const INTERNET_SECURITY_MGR_SITE: Guid = guid("79eac9ed-baf9-11ce-8c82-00aa004ba90b");

pub unsafe extern "win64" fn IUnknown_GetWindow(obj: LPVOID, out: *mut HWND) -> HRESULT {
    if !writable(out) {
        return if obj.is_null() { E_FAIL } else { E_POINTER };
    }
    out.write_unaligned(null_mut());
    if obj.is_null() {
        return E_FAIL;
    }
    // IShellView inherits IOleWindow, but some implementations respond
    // only to the derived IID. All three interfaces use GetWindow at slot 3.
    let iface = match query(obj, &OLE_WINDOW)
        .or_else(|_| query(obj, &SHELL_VIEW))
        .or_else(|_| query(obj, &INTERNET_SECURITY_MGR_SITE))
    {
        Ok(iface) => iface,
        Err(hr) => return hr,
    };
    let hr = checked_slot(iface.as_ptr(), 3, out as u64, 0, 0);
    if hr < 0 {
        out.write_unaligned(null_mut());
    }
    hr
}

pub unsafe extern "win64" fn ConnectToConnectionPoint(
    sink: LPVOID,
    iid: *const Guid,
    connect: BOOL,
    target: LPVOID,
    cookie: *mut u32,
    out: *mut LPVOID,
) -> HRESULT {
    if !out.is_null() {
        if !writable(out) {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
    }
    if target.is_null()
        || (connect != FALSE && sink.is_null())
        || !readable(iid)
        || !writable(cookie)
    {
        return E_FAIL;
    }
    let container = match query(target, &com::IID_IConnectionPointContainer) {
        Ok(container) => container,
        Err(hr) => return hr,
    };
    let point = match find_point(&container, iid) {
        Ok(point) => point,
        Err(hr) => return hr,
    };
    let hr = if connect != FALSE {
        checked_slot(point.as_ptr(), 5, sink as u64, cookie as u64, 0)
    } else {
        checked_slot(point.as_ptr(), 6, u64::from(cookie.read_unaligned()), 0, 0)
    };
    if hr < 0 {
        cookie.write_unaligned(0);
    } else if !out.is_null() {
        out.write_unaligned(point.into_raw());
    }
    // Both references are owned locally unless the caller kept the point.
    hr
}

// The following COM ordinals take borrowed pointers. QueryInterface owns
// the temporary reference, released by ComPtr after the guest callback.
// Slot numbers follow Wine include/{docobj,ocidl,shdeprecated,shobjidl}.idl
// and include/shlobj.h (IInputObject and IInputObjectSite).
const OLE_COMMAND_TARGET: Guid = guid("b722bccb-4e68-101b-a2bc-00aa00404770");
const OLE_CONTROL_SITE: Guid = guid("b196b289-bab4-101a-b69c-00aa00341d07");
const INPUT_OBJECT: Guid = guid("68284faa-6a48-11d0-8c78-00c04fd918b4");
const INPUT_OBJECT_SITE: Guid = guid("f1db8392-7331-11d0-8c99-00a0c92dbfe8");
const SHELL_SERVICE: Guid = guid("5836fb00-8187-11cf-a12b-00aa004ae837");
const PERSIST_FOLDER: Guid = guid("000214ea-0000-0000-c000-000000000046");
const PERSIST_PROPERTY_BAG: Guid = guid("37d84f60-42cb-11ce-8135-00aa004bb851");
const PROFFER_SERVICE: Guid = guid("cb728b20-f786-11ce-92ad-00aa00a74cd0");
const WEB_BROWSER_APP: Guid = guid("0002df05-0000-0000-c000-000000000046");

unsafe fn invoke_interface(
    obj: LPVOID,
    null_error: HRESULT,
    iid: &Guid,
    slot: usize,
    args: &[u64],
) -> HRESULT {
    if obj.is_null() {
        return null_error;
    }
    let iface = match query(obj, iid) {
        Ok(iface) => iface,
        Err(hr) => return hr,
    };
    if !valid_table(iface.as_ptr(), slot) {
        return E_POINTER;
    }
    com::com_call_slot_raw(iface.as_ptr(), slot, args).map_or(E_NOTIMPL, |r| r as HRESULT)
}

pub(super) unsafe extern "win64" fn IUnknown_QueryStatus(
    obj: LPVOID,
    group: *const Guid,
    count: u32,
    commands: LPVOID,
    text: LPVOID,
) -> HRESULT {
    invoke_interface(
        obj,
        E_FAIL,
        &OLE_COMMAND_TARGET,
        3,
        &[group as u64, u64::from(count), commands as u64, text as u64],
    )
}

unsafe fn run_command(
    target: LPVOID,
    group: *const Guid,
    id: u32,
    options: u32,
    input: LPVOID,
    output: LPVOID,
) -> HRESULT {
    if !valid_table(target, 4) {
        return E_POINTER;
    }
    com::com_call_slot_raw(
        target,
        4,
        &[
            group as u64,
            u64::from(id),
            u64::from(options),
            input as u64,
            output as u64,
        ],
    )
    .map_or(E_NOTIMPL, |r| r as HRESULT)
}

pub(super) unsafe extern "win64" fn IUnknown_Exec(
    obj: LPVOID,
    group: *const Guid,
    id: u32,
    options: u32,
    input: LPVOID,
    output: LPVOID,
) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    match query(obj, &OLE_COMMAND_TARGET) {
        Ok(target) => run_command(target.as_ptr(), group, id, options, input, output),
        Err(hr) => hr,
    }
}

const OLECMDERR_E_NOTSUPPORTED: HRESULT = 0x8004_0100u32 as i32;
const OLECMDERR_E_UNKNOWNGROUP: HRESULT = 0x8004_0104u32 as i32;
const CGID_EXPLORER: Guid = guid("000214d0-0000-0000-c000-000000000046");

// The Wine ordinal.c entry points decline every command. These IDs come
// from docobj.idl. Group-specific results follow the Windows observations
// in ReactOS modules/rostests/apitests/shlwapi/IsQSForward.cpp.
pub(super) unsafe extern "win64" fn IsQSForward(
    group: *const Guid,
    count: u32,
    commands: *const u32,
) -> HRESULT {
    if count as i32 <= 0 {
        return OLECMDERR_E_NOTSUPPORTED;
    }
    if !group.is_null() {
        if !readable(group) {
            return E_POINTER;
        }
        if group.read_unaligned() != CGID_EXPLORER {
            let version = crate::kernel32::sysinfo::GetVersion();
            return if (version & 255, (version >> 8) & 255) >= (6, 2) {
                OLECMDERR_E_UNKNOWNGROUP
            } else {
                OLECMDERR_E_NOTSUPPORTED
            };
        }
    }
    // OLECMD is a pair of DWORDs. Only cmdID is an input here.
    if !valid_buffer(commands, count as usize * 8, false) {
        return E_POINTER;
    }
    let mut ids = (0..count as usize).map(|i| commands.add(2 * i).read_unaligned());
    if !group.is_null() {
        return if ids.any(|id| matches!(id, 17 | 42..=44)) {
            1
        } else {
            OLECMDERR_E_NOTSUPPORTED
        };
    }
    let mut classes = 0;
    for id in ids {
        classes |= match id {
            11..=13 | 17 => 1, // cut, copy, paste, select all
            22 | 23 | 36 => 2, // refresh, stop, enable interaction
            _ => return OLECMDERR_E_NOTSUPPORTED,
        };
    }
    classes
}

pub(super) unsafe extern "win64" fn MayQSForward(
    target: LPVOID,
    enabled: i32,
    group: *const Guid,
    count: u32,
    commands: *mut u32,
    text: LPVOID,
) -> HRESULT {
    if enabled <= 0 || IsQSForward(group, count, commands) <= 0 {
        return OLECMDERR_E_NOTSUPPORTED;
    }
    if !valid_buffer(commands, count as usize * 8, true) {
        return E_POINTER;
    }
    IUnknown_QueryStatus(target, group, count, commands.cast(), text)
}

pub(super) unsafe extern "win64" fn MayExecForward(
    target: LPVOID,
    enabled: i32,
    group: *const Guid,
    id: u32,
    options: u32,
    input: LPVOID,
    output: LPVOID,
) -> HRESULT {
    if enabled <= 0 || IsQSForward(group, 1, [id, 0].as_ptr()) <= 0 {
        return OLECMDERR_E_NOTSUPPORTED;
    }
    IUnknown_Exec(target, group, id, options, input, output)
}

// Wine's #283 visits the full sink list. The contract for its final two
// DWORDs is unknown, so do not infer cancellation from any VARIANT contents.
pub(super) unsafe extern "win64" fn IConnectionPoint_InvokeWithCancel(
    point: LPVOID,
    dispid: i32,
    params: LPVOID,
    first: u32,
    second: u32,
) -> HRESULT {
    if first != 0 || second != 0 {
        log::warn!(
            "SHLWAPI #283: cancellation parameters {first:#x}, {second:#x} are not interpreted"
        );
    }
    if !params.is_null() && !readable(params.cast::<DispParams>()) {
        return E_POINTER;
    }
    IConnectionPoint_SimpleInvoke(point, dispid, params)
}

pub(super) unsafe fn valid_table(object: LPVOID, slot: usize) -> bool {
    if !readable(object.cast::<*const usize>()) {
        return false;
    }
    let vt = object.cast::<*const usize>().read_unaligned();
    valid_buffer(vt, (slot + 1) * size_of::<usize>(), false)
}

// An interface can come from a guest callback, even on success. Check
// the entire method slot before reading the target through the COM bridge.
unsafe fn checked_slot(object: LPVOID, slot: usize, a: u64, b: u64, c: u64) -> HRESULT {
    if !valid_table(object, slot) {
        return E_POINTER;
    }
    com::com_call_slot(object, slot, a, b, c)
}

// shlwapi.h declares these entry points. Wine 12 reserves #512/#513
// without bodies. Reuse its shell32 PIDL stream format (also used by
// MS-SHLLINK section 2.2) and this runtime's validated IL stream helpers.
pub unsafe extern "win64" fn IStream_ReadPidl(stream: LPVOID, out: *mut *mut u8) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !valid_table(stream, 3) {
        return E_INVALIDARG;
    }
    // Unlike ILLoadFromStream's replace-in-place behavior, ppidlOut is
    // output-only. Never read or release an old pointer supplied here.
    let mut value = null_mut();
    let hr = crate::misc::shell32::ILLoadFromStream(stream, &mut value);
    if hr >= 0 {
        out.write_unaligned(value);
    }
    hr
}

pub unsafe extern "win64" fn IStream_WritePidl(stream: LPVOID, pidl: *const u8) -> HRESULT {
    if !valid_table(stream, 4) {
        return E_INVALIDARG;
    }
    crate::misc::shell32::ILSaveToStream(stream, pidl)
}

pub(in crate::misc) unsafe extern "win64" fn SHIsEmptyStream(stream: LPVOID) -> BOOL {
    let mut stat = STATSTG::default();
    if checked_slot(stream, 12, &mut stat as *mut STATSTG as u64, 1, 0) >= 0 {
        return (stat.cb_size == 0) as BOOL;
    }
    // If Stat is unavailable Wine probes exactly one DWORD, and rewinds
    // only on a full read. A short read leaves the position advanced.
    let mut value = 0u32;
    let mut count = 0u32;
    let hr = checked_slot(
        stream,
        3,
        &mut value as *mut u32 as u64,
        4,
        &mut count as *mut u32 as u64,
    );
    if hr >= 0 && count == 4 {
        checked_slot(stream, 5, 0, 0, 0);
        FALSE
    } else {
        TRUE
    }
}

const CONTEXT_MENU: Guid = guid("000214e4-0000-0000-c000-000000000046");
const CMIC_MASK_ASYNCOK: u32 = 0x0010_0000;
const FIRST_COMMAND: u32 = 1;
const LAST_COMMAND: u32 = 0x7fff;

// Win64 CMINVOKECOMMANDINFO from Wine include/shobjidl.idl.
#[repr(C)]
struct CommandInfo {
    size: u32,
    mask: u32,
    owner: HWND,
    verb: *const u8,
    parameters: *const u8,
    directory: *const u8,
    show: i32,
    hotkey: u32,
    icon: HANDLE,
}
const _: () = assert!(size_of::<CommandInfo>() == 56);

struct Popup(usize);

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe { crate::user32::misc::DestroyMenu(self.0) };
    }
}

pub(super) unsafe extern "win64" fn SHInvokeDefaultCommand(
    owner: HWND,
    folder: LPVOID,
    child: *const u8,
) -> HRESULT {
    SHInvokeCommand(owner, folder, child, 0)
}

pub(super) unsafe extern "win64" fn SHInvokeCommand(
    owner: HWND,
    folder: LPVOID,
    child: *const u8,
    command: u32,
) -> HRESULT {
    use crate::user32::misc::{CreatePopupMenu, GetMenuDefaultItem};
    if folder.is_null() {
        return E_FAIL;
    }
    if !valid_table(folder, 10) {
        return E_POINTER;
    }
    // IShellFolder::GetUIObjectOf takes an array of child PIDL pointers.
    let mut raw: LPVOID = null_mut();
    let hr = com::com_call_slot_raw(
        folder,
        10,
        &[
            owner as u64,
            1,
            &child as *const _ as u64,
            &CONTEXT_MENU as *const Guid as u64,
            0,
            &mut raw as *mut LPVOID as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |hr| hr as HRESULT);
    let context = match returned_interface(hr, raw, false) {
        Ok(iface) => iface,
        Err(hr) => return hr,
    };
    if !valid_table(context.as_ptr(), 4) {
        return E_POINTER;
    }
    let handle = CreatePopupMenu();
    if handle == 0 {
        return E_OUTOFMEMORY;
    }
    let popup = Popup(handle);
    let flags = u64::from(command == 0); // CMF_DEFAULTONLY or CMF_NORMAL
    let hr = com::com_call_slot_raw(
        context.as_ptr(),
        3,
        &[
            popup.0 as u64,
            0,
            u64::from(FIRST_COMMAND),
            u64::from(LAST_COMMAND),
            flags,
        ],
    )
    .map_or(E_NOINTERFACE, |hr| hr as HRESULT);
    if hr < 0 {
        return hr;
    }
    let id = if command == 0 {
        GetMenuDefaultItem(popup.0, 0, 0)
    } else {
        command
    };
    if id == u32::MAX {
        return E_FAIL;
    }
    if !(FIRST_COMMAND..=LAST_COMMAND).contains(&id) {
        return E_INVALIDARG;
    }
    // CMINVOKECOMMANDINFO::lpVerb is a zero-based offset from idCmdFirst.
    // Wine passes the full menu ID here, which selects the next verb on
    // a standard IContextMenu (including the runtime's own shell menus).
    let info = CommandInfo {
        size: size_of::<CommandInfo>() as u32,
        mask: CMIC_MASK_ASYNCOK,
        owner,
        verb: (id - FIRST_COMMAND) as usize as *const u8,
        parameters: null(),
        directory: null(),
        show: 1, // SW_SHOWNORMAL
        hotkey: 0,
        icon: null_mut(),
    };
    checked_slot(
        context.as_ptr(),
        4,
        &info as *const CommandInfo as u64,
        0,
        0,
    )
}

pub(super) unsafe extern "win64" fn SHIsSameObject(a: LPVOID, b: LPVOID) -> BOOL {
    if a.is_null() || b.is_null() {
        return FALSE;
    }
    if a == b {
        return TRUE;
    }
    let Ok(one) = query_interface(a, &com::IID_IUnknown, true) else {
        return FALSE;
    };
    let Ok(two) = query_interface(b, &com::IID_IUnknown, true) else {
        return FALSE;
    };
    (one.as_ptr() == two.as_ptr()) as BOOL
}

pub(super) unsafe extern "win64" fn IUnknown_SetOwner(obj: LPVOID, owner: LPVOID) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    match query_interface(obj, &SHELL_SERVICE, true) {
        Ok(service) => checked_slot(service.as_ptr(), 3, owner as u64, 0, 0),
        Err(hr) => hr,
    }
}

pub(in crate::misc) unsafe extern "win64" fn IUnknown_GetClassID(obj: LPVOID, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    if obj.is_null() {
        out.write_unaligned(Guid::ZERO);
        return E_FAIL;
    }
    let iface = query_interface(obj, &com::IID_IPersist, true)
        .or_else(|_| query_interface(obj, &PERSIST_FOLDER, true));
    match iface {
        Ok(persist) => checked_slot(persist.as_ptr(), 3, out as u64, 0, 0),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn SHSkipJunction(context: LPVOID, clsid: *const Guid) -> BOOL {
    if context.is_null() || !readable(clsid) {
        return FALSE;
    }
    let key = crate::strings::to_wide_z("Skip Binding CLSID");
    let mut param: LPVOID = null_mut();
    // IBindCtx::GetObjectParam, include/objidl.idl.
    if checked_slot(
        context,
        10,
        key.as_ptr() as u64,
        &mut param as *mut LPVOID as u64,
        0,
    ) < 0
    {
        return FALSE;
    }
    let Ok(bound) = returned_interface(S_OK, param, false) else {
        return FALSE;
    };
    let mut actual = Guid::ZERO;
    (IUnknown_GetClassID(bound.as_ptr(), &mut actual) >= 0 && actual == clsid.read_unaligned())
        as BOOL
}

pub(super) unsafe extern "win64" fn SHSimulateDrop(
    target: LPVOID,
    data: LPVOID,
    keys: u32,
    point: *const u64,
    effect: *mut u32,
) -> BOOL {
    if !valid_table(target, 6) || (!point.is_null() && !readable(point)) {
        return FALSE;
    }
    let mut defaults = 1u32 | 2 | 4; // COPY | MOVE | LINK
    let effect = if effect.is_null() {
        &mut defaults as *mut u32
    } else {
        effect
    };
    if !writable(effect) {
        return FALSE;
    }
    // POINTL is two LONGs passed together in one Win64 integer slot.
    let coords = if point.is_null() {
        0
    } else {
        point.read_unaligned()
    };
    let args = [data as u64, u64::from(keys), coords, effect as u64];
    if com::com_call_slot_raw(target, 3, &args).is_none() {
        return FALSE;
    }
    if effect.read_unaligned() != 0 {
        // Wine's BOOL carries Drop's HRESULT verbatim, including S_OK == 0.
        return com::com_call_slot_raw(target, 6, &args).map_or(FALSE, |r| r as BOOL);
    }
    com::com_call_slot_raw(target, 5, &[]).is_some() as BOOL
}

pub(super) unsafe extern "win64" fn SHLoadFromPropertyBag(obj: LPVOID, bag: LPVOID) -> u32 {
    // IPersistPropertyBag extends IPersist. Load follows GetClassID and InitNew.
    invoke_interface(obj, E_FAIL, &PERSIST_PROPERTY_BAG, 5, &[bag as u64, 0]) as u32
}

pub(super) unsafe extern "win64" fn IUnknown_TranslateAcceleratorOCS(
    obj: LPVOID,
    message: LPVOID,
    modifiers: u32,
) -> HRESULT {
    invoke_interface(
        obj,
        E_INVALIDARG,
        &OLE_CONTROL_SITE,
        7,
        &[message as u64, u64::from(modifiers)],
    )
}

pub(super) unsafe extern "win64" fn IUnknown_OnFocusOCS(obj: LPVOID, focus: BOOL) -> HRESULT {
    invoke_interface(
        obj,
        E_FAIL,
        &OLE_CONTROL_SITE,
        8,
        &[u64::from(focus as u32)],
    )
}

pub(super) unsafe extern "win64" fn SHWeakQueryInterface(
    outer: LPVOID,
    inner: LPVOID,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if outer.is_null() || inner.is_null() {
        return E_NOINTERFACE;
    }
    if !readable(iid) || !valid_table(outer, 2) || !valid_table(inner, 0) {
        return E_POINTER;
    }
    let hr = com::com_call_qi(inner, iid, out);
    if hr >= 0 {
        com::com_call_release(outer);
    }
    hr
}

pub(super) unsafe extern "win64" fn SHWeakReleaseInterface(outer: LPVOID, inner: *mut LPVOID) {
    if outer.is_null() || !writable(inner) {
        return;
    }
    let object = inner.read_unaligned();
    if valid_table(object, 2) && valid_table(outer, 1) {
        com::com_call_add_ref(outer);
        com::com_call_release(object);
        inner.write_unaligned(null_mut());
    }
}

pub(super) unsafe extern "win64" fn IUnknown_EnableModeless(obj: LPVOID, enable: BOOL) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    // The method has a different slot on each interface. Include inherited
    // IOleWindow and IOleInPlaceUIWindow methods, not IDL call_as proxies.
    let interfaces = [
        (guid("00000117-0000-0000-c000-000000000046"), 9), // IOleInPlaceActiveObject
        (guid("00000116-0000-0000-c000-000000000046"), 13), // IOleInPlaceFrame
        (guid("000214e2-0000-0000-c000-000000000046"), 9), // IShellBrowser
        (INTERNET_SECURITY_MGR_SITE, 4),
        (guid("bd3f23c0-d43e-11cf-893b-00aa00bdce1a"), 8), // IDocHostUIHandler
    ];
    let mut last = E_NOINTERFACE;
    for (iid, slot) in interfaces {
        match query(obj, &iid) {
            Ok(iface) => {
                if !valid_table(iface.as_ptr(), slot) {
                    return E_POINTER;
                }
                // This helper reports whether it found and invoked the
                // method, ignoring the callee's HRESULT as Wine does.
                return match com::com_call_slot_raw(
                    iface.as_ptr(),
                    slot,
                    &[u64::from(enable as u32)],
                ) {
                    Some(_) => S_OK,
                    None => E_NOTIMPL,
                };
            }
            Err(hr) => last = hr,
        }
    }
    last
}

pub(super) unsafe extern "win64" fn IShellFolder_EnumObjects(
    folder: LPVOID,
    owner: HWND,
    flags: u32,
    out: *mut LPVOID,
) -> HRESULT {
    checked_slot(folder, 4, owner as u64, u64::from(flags), out as u64)
}

pub(super) unsafe extern "win64" fn IUnknown_TranslateAcceleratorIO(
    obj: LPVOID,
    message: LPVOID,
) -> HRESULT {
    invoke_interface(obj, E_INVALIDARG, &INPUT_OBJECT, 5, &[message as u64])
}

pub(super) unsafe extern "win64" fn IUnknown_UIActivateIO(
    obj: LPVOID,
    activate: BOOL,
    message: LPVOID,
) -> HRESULT {
    if obj.is_null() {
        return E_FAIL;
    }
    match query_interface(obj, &INPUT_OBJECT, true) {
        Ok(iface) => checked_slot(
            iface.as_ptr(),
            3,
            u64::from(activate as u32),
            message as u64,
            0,
        ),
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn IUnknown_HasFocusIO(obj: LPVOID) -> HRESULT {
    invoke_interface(obj, E_INVALIDARG, &INPUT_OBJECT, 4, &[])
}

pub(super) unsafe extern "win64" fn IUnknown_OnFocusChangeIS(
    obj: LPVOID,
    focus: LPVOID,
    active: BOOL,
) -> HRESULT {
    invoke_interface(
        obj,
        E_INVALIDARG,
        &INPUT_OBJECT_SITE,
        3,
        &[focus as u64, u64::from(active as u32)],
    )
}

unsafe fn service(
    obj: LPVOID,
    service: *const Guid,
    iid: &Guid,
    exact: bool,
) -> Result<ComPtr, HRESULT> {
    let mut out = null_mut();
    let hr = crate::misc::shcore::IUnknown_QueryService(obj, service, iid, &mut out);
    returned_interface(hr, out, exact)
}

pub(super) unsafe extern "win64" fn IUnknown_QueryServiceExec(
    obj: LPVOID,
    sid: *const Guid,
    group: *const Guid,
    id: u32,
    options: u32,
    input: LPVOID,
    output: LPVOID,
) -> HRESULT {
    match service(obj, sid, &OLE_COMMAND_TARGET, true) {
        Ok(target) => run_command(target.as_ptr(), group, id, options, input, output),
        Err(hr) => hr,
    }
}

pub(in crate::misc) unsafe extern "win64" fn IUnknown_ProfferService(
    obj: LPVOID,
    sid: *const Guid,
    provider: LPVOID,
    cookie: *mut u32,
) -> HRESULT {
    let proffer = match service(obj, &PROFFER_SERVICE, &PROFFER_SERVICE, true) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if !writable(cookie) {
        return E_POINTER;
    }
    if provider.is_null() {
        let hr = checked_slot(
            proffer.as_ptr(),
            4,
            u64::from(cookie.read_unaligned()),
            0,
            0,
        );
        cookie.write_unaligned(0);
        hr
    } else {
        checked_slot(
            proffer.as_ptr(),
            3,
            sid as u64,
            provider as u64,
            cookie as u64,
        )
    }
}

pub(super) unsafe extern "win64" fn IUnknown_QueryServiceForWebBrowserApp(
    obj: LPVOID,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    crate::misc::shcore::IUnknown_QueryService(obj, &WEB_BROWSER_APP, iid, out)
}

// Wine identifies this private service by its tested SID, IID and first
// method's four pointer arguments. The pointed-to data stays opaque.
const RESTRICT_SERVICE: Guid = guid("d12f26b2-d90a-11d0-830d-00aa005b4383");
const RESTRICT_INTERFACE: Guid = guid("d12f26b1-d90a-11d0-830d-00aa005b4383");

pub(super) unsafe extern "win64" fn IUnknown_HandleIRestrict(
    obj: LPVOID,
    first: LPVOID,
    second: LPVOID,
    third: LPVOID,
    fourth: LPVOID,
) -> HRESULT {
    if obj.is_null() || fourth.is_null() {
        return E_INVALIDARG;
    }
    let restrict = match service(obj, &RESTRICT_SERVICE, &RESTRICT_INTERFACE, false) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    if !valid_table(restrict.as_ptr(), 3) {
        return E_POINTER;
    }
    com::com_call_slot_raw(
        restrict.as_ptr(),
        3,
        &[first as u64, second as u64, third as u64, fourth as u64],
    )
    .map_or(E_NOTIMPL, |r| r as HRESULT)
}

const OBJECT_COMPAT_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\ShellCompatibility\Objects";
const MACHINE_HIVE: HANDLE = 0x8000_0002usize as HANDLE;
const COMPAT_FLAGS: [(&str, u32); 13] = [
    ("OTNEEDSSFCACHE", 0x0001),
    ("NO_WEBVIEW", 0x0002),
    ("UNBINDABLE", 0x0004),
    ("PINDLL", 0x0008),
    ("NEEDSFILESYSANCESTOR", 0x0010),
    ("NOTAFILESYSTEM", 0x0020),
    ("CTXMENU_NOVERBS", 0x0040),
    ("CTXMENU_LIMITEDQI", 0x0080),
    ("COCREATESHELLFOLDERONLY", 0x0100),
    ("NEEDSSTORAGEANCESTOR", 0x0200),
    ("NOLEGACYWEBVIEW", 0x0400),
    ("CTXMENU_XPQCMFLAGS", 0x1000),
    ("NOIPROPERTYSTORE", 0x2000),
];

pub(in crate::misc) unsafe extern "win64" fn SHGetObjectCompatFlags(obj: LPVOID, clsid: *const Guid) -> u32 {
    use crate::advapi32::{RegCloseKey, RegEnumValueW, RegOpenKeyW};

    let mut id = Guid::ZERO;
    if clsid.is_null() {
        // Resolve the class through the same persistence interfaces used by
        // IUnknown_GetClassID when the caller supplies only the object.
        if IUnknown_GetClassID(obj, &mut id) < 0 {
            return 0;
        }
    } else if readable(clsid) {
        id = clsid.read_unaligned();
    } else {
        return 0;
    }
    let text = crate::misc::guid_string((&id as *const Guid).cast());
    let path = crate::strings::to_wide_z(&format!(r"{OBJECT_COMPAT_PATH}\{text}"));
    let mut key = null_mut();
    if RegOpenKeyW(MACHINE_HIVE, path.as_ptr(), &mut key) != err::ERROR_SUCCESS {
        return 0;
    }
    // The value's name determines its bit. Payload type and data are immaterial.
    let mut flags = 0;
    let mut name = [0u16; 30];
    for index in 0..u32::MAX {
        let mut length = name.len() as u32;
        match RegEnumValueW(
            key,
            index,
            name.as_mut_ptr(),
            &mut length,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) {
            err::ERROR_SUCCESS => (),
            err::ERROR_MORE_DATA => continue, // Longer than every recognized name.
            _ => break,
        }
        let value = &name[..length as usize];
        if let Some((_, bit)) = COMPAT_FLAGS
            .iter()
            .find(|(candidate, _)| value.iter().copied().eq(candidate.encode_utf16()))
        {
            flags |= *bit;
        }
    }
    RegCloseKey(key);
    flags
}

const VT_I4: u16 = 3;

pub(super) unsafe extern "win64" fn SHPropertyBag_ReadLONG(
    bag: LPVOID,
    name: *const u16,
    value: *mut i32,
) -> HRESULT {
    const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as i32;
    if bag.is_null() || name.is_null() || !writable(value) {
        return E_INVALIDARG;
    }
    // Request a VT_I4 through IPropertyBag::Read. Win64 VARIANT is 24
    // bytes and its data starts at offset 8.
    let mut variant = [u64::from(VT_I4), 0, 0];
    let hr = checked_slot(bag, 3, name as u64, variant.as_mut_ptr() as u64, 0);
    if hr >= 0 {
        if variant[0] as u16 != VT_I4 {
            crate::misc::oleaut32::VariantClear(variant.as_mut_ptr().cast());
            return DISP_E_BADVARTYPE;
        }
        value.write_unaligned(variant[1] as i32);
    }
    hr
}

// Win64 DISPPARAMS and VARIANTARG, Wine include/oaidl.idl. Arguments are
// borrowed by the dispatch call. Packing must not AddRef or free pointers.
#[repr(C)]
struct DispParams {
    values: *mut u8,
    named_ids: *mut i32,
    count: u32,
    named_count: u32,
}
const _: () = assert!(size_of::<DispParams>() == 24);
const VARIANT_SIZE: usize = 24;
const PROPERTY_NOTIFY_SINK: Guid = guid("9bfbbc02-eff1-101a-84ed-00aa00341d07");

pub(super) unsafe extern "win64" fn SHPackDispParamsV(
    params: LPVOID,
    values: *mut u8,
    count: u32,
    list: *const u64,
) -> HRESULT {
    let params = params.cast::<DispParams>();
    let bytes = count as usize * VARIANT_SIZE;
    let slots = count as usize * 2 * size_of::<u64>();
    if !writable(params) || !valid_buffer(values, bytes, true) || !valid_buffer(list, slots, false)
    {
        return E_POINTER;
    }
    params.write_unaligned(DispParams {
        values,
        named_ids: null_mut(),
        count,
        named_count: 0,
    });
    let mut va = crate::va::VaList::new(list.cast());
    for index in (0..count as usize).rev() {
        let vt = va.next_u64() as u16;
        let value = va.next_u64();
        let item = values.add(index * VARIANT_SIZE);
        let payload = item.add(8);
        if vt & 0x4000 != 0 || matches!(vt, 8 | 9 | 13) {
            // VT_BYREF, VT_BSTR, VT_DISPATCH and VT_UNKNOWN.
            item.cast::<u16>().write_unaligned(vt);
            payload.cast::<u64>().write_unaligned(value);
        } else if vt == 11 {
            item.cast::<u16>().write_unaligned(vt);
            payload.cast::<u16>().write_unaligned(value as u16); // VT_BOOL
        } else {
            // Wine consumes unsupported tags as a LONG, setting VT_I4.
            item.cast::<u16>().write_unaligned(VT_I4);
            payload.cast::<u32>().write_unaligned(value as u32);
        }
    }
    S_OK
}

unsafe fn find_point(container: &ComPtr, iid: *const Guid) -> Result<ComPtr, HRESULT> {
    let mut found: LPVOID = null_mut();
    let hr = checked_slot(
        container.as_ptr(),
        4,
        iid as u64,
        &mut found as *mut LPVOID as u64,
        0,
    );
    returned_interface(hr, found, false)
}

unsafe fn connection_point(obj: LPVOID, iid: *const Guid) -> Result<ComPtr, HRESULT> {
    if obj.is_null() {
        return Err(E_NOINTERFACE);
    }
    let container = query(obj, &com::IID_IConnectionPointContainer)?;
    find_point(&container, iid)
}

// IEnumConnections::Next returns one owned IUnknown per successful call.
// The enumerator, sink, and each queried interface have independent lifetimes.
unsafe fn visit_connections(
    point: LPVOID,
    need_count: bool,
    mut visit: impl FnMut(LPVOID) -> Result<(), HRESULT>,
) -> HRESULT {
    if point.is_null() {
        return E_NOINTERFACE;
    }
    let mut raw: LPVOID = null_mut();
    let result = checked_slot(point, 7, &mut raw as *mut LPVOID as u64, 0, 0);
    let enumerator = match returned_interface(result, raw, false) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    loop {
        let mut data = com::ConnectData {
            punk: null_mut(),
            cookie: 0,
            _pad: 0,
        };
        let mut fetched = 0u32;
        let next = checked_slot(
            enumerator.as_ptr(),
            3,
            1,
            &mut data as *mut com::ConnectData as u64,
            if need_count {
                &mut fetched as *mut u32 as u64
            } else {
                0
            },
        );
        if next != S_OK {
            return if next < 0 { next } else { result };
        }
        let sink = match returned_interface(next, data.punk, true) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        if let Err(hr) = visit(sink.as_ptr()) {
            return hr;
        }
    }
}

pub(super) unsafe extern "win64" fn IConnectionPoint_OnChanged(
    point: LPVOID,
    dispid: i32,
) -> HRESULT {
    visit_connections(point, true, |sink| {
        if let Ok(notify) = query(sink, &PROPERTY_NOTIFY_SINK) {
            if !valid_table(notify.as_ptr(), 3) {
                return Err(E_POINTER);
            }
            // One sink's HRESULT does not suppress delivery to other sinks.
            com::com_call_slot_raw(notify.as_ptr(), 3, &[u64::from(dispid as u32)])
                .ok_or(E_NOTIMPL)?;
        }
        Ok(())
    })
}

pub(super) unsafe extern "win64" fn IUnknown_CPContainerOnChanged(
    obj: LPVOID,
    dispid: i32,
) -> HRESULT {
    match connection_point(obj, &PROPERTY_NOTIFY_SINK) {
        Ok(point) => IConnectionPoint_OnChanged(point.as_ptr(), dispid),
        Err(hr) => hr,
    }
}

unsafe fn invoke_by_iid(point: LPVOID, iid: Option<&Guid>, dispid: i32, params: LPVOID) -> HRESULT {
    let mut empty = DispParams {
        values: null_mut(),
        named_ids: null_mut(),
        count: 0,
        named_count: 0,
    };
    let params = if params.is_null() {
        (&mut empty as *mut DispParams).cast()
    } else {
        params
    };
    let hr = visit_connections(point, false, |sink| {
        let dispatch = iid
            .and_then(|id| query(sink, id).ok())
            .or_else(|| query(sink, &com::IID_IDispatch).ok());
        let Some(dispatch) = dispatch else {
            return Ok(());
        };
        if !valid_table(dispatch.as_ptr(), 6) {
            return Err(E_POINTER);
        }
        let table = dispatch.as_ptr().cast::<*const usize>().read_unaligned();
        // IDispatch::Invoke uses nine slots, including the last optional
        // puArgErr. An eight-slot dispatcher cannot safely make this call.
        let invoke = table.add(6).read_unaligned();
        crate::call_guest9(
            invoke,
            [
                dispatch.as_ptr() as u64,
                u64::from(dispid as u32),
                &Guid::ZERO as *const Guid as u64,
                0,
                1,
                params as u64,
                0,
                0,
                0,
            ],
        )
        .ok_or(E_NOTIMPL)?;
        Ok(())
    });
    if hr < 0 {
        hr
    } else {
        S_OK
    }
}

pub(super) unsafe extern "win64" fn IConnectionPoint_SimpleInvoke(
    point: LPVOID,
    dispid: i32,
    params: LPVOID,
) -> HRESULT {
    let mut iid = Guid::ZERO;
    let hr = checked_slot(point, 3, &mut iid as *mut Guid as u64, 0, 0);
    invoke_by_iid(point, (hr >= 0).then_some(&iid), dispid, params)
}

// Keep the variadic thunks private to the ordinal table. On ARM64 the
// translator supplies the Win64 home area followed by stack arguments.
// Native callers without a guest stack have only the thunk's 12 slots.
mod variadic {
    use super::*;
    use crate::va::win64_varargs_thunk;

    unsafe fn arguments(args: *const u64, fixed: usize, count: u32) -> bool {
        let slots = fixed + count as usize * 2;
        let bytes = slots * size_of::<u64>();
        #[cfg(not(target_arch = "x86_64"))]
        {
            let (lo, hi) = crate::incoming_rsp();
            if lo == args as u64 && lo != 0 {
                if hi.saturating_sub(lo) < bytes as u64 {
                    return false;
                }
            } else if slots > 12 {
                return false;
            }
        }
        valid_buffer(args, bytes, false)
    }

    win64_varargs_thunk!(SHPackDispParams => pack);
    unsafe extern "win64" fn pack(args: *const u64) -> HRESULT {
        if !arguments(args, 3, 0) {
            return E_POINTER;
        }
        let count = args.add(2).read_unaligned() as u32;
        if !arguments(args, 3, count) {
            return E_POINTER;
        }
        SHPackDispParamsV(
            args.read_unaligned() as LPVOID,
            args.add(1).read_unaligned() as *mut u8,
            count,
            args.add(3),
        )
    }

    win64_varargs_thunk!(IUnknown_CPContainerInvokeParam => invoke_param);
    unsafe extern "win64" fn invoke_param(args: *const u64) -> HRESULT {
        if !arguments(args, 5, 0) {
            return E_POINTER;
        }
        let obj = args.read_unaligned() as LPVOID;
        let iid = args.add(1).read_unaligned() as *const Guid;
        let dispid = args.add(2).read_unaligned() as i32;
        let values = args.add(3).read_unaligned() as *mut u8;
        let count = args.add(4).read_unaligned() as u32;
        if obj.is_null() {
            return E_NOINTERFACE;
        }
        if !readable(iid) || !arguments(args, 5, count) {
            return E_POINTER;
        }
        let point = match connection_point(obj, iid) {
            Ok(point) => point,
            Err(hr) => return hr,
        };
        let mut params = std::mem::MaybeUninit::<DispParams>::uninit();
        let hr = SHPackDispParamsV(params.as_mut_ptr().cast(), values, count, args.add(5));
        if hr < 0 {
            return hr;
        }
        invoke_by_iid(
            point.as_ptr(),
            Some(&iid.read_unaligned()),
            dispid,
            params.as_mut_ptr().cast(),
        )
    }
}

pub(super) use variadic::{IUnknown_CPContainerInvokeParam, SHPackDispParams};

const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const FILE_MAP_ALL_ACCESS: u32 = 0x000f_001f;
const FILE_MAP_READ: u32 = 0x4;
const FILE_MAP_READ_WRITE: u32 = FILE_MAP_READ | 0x2;
const HEADER: u32 = size_of::<u32>() as u32;

// Wine #11 accepts arbitrary duplicable handles. Let OpenProcess and
// DuplicateHandle decide which process pairs can really exchange handles.
pub(in crate::misc) unsafe extern "win64" fn SHMapHandle(
    handle: HANDLE,
    source_pid: u32,
    destination_pid: u32,
    access: u32,
    options: u32,
) -> HANDLE {
    if handle.is_null() {
        return null_mut();
    }
    const PROCESS_DUP_HANDLE: u32 = 0x0040;
    let current = process::GetCurrentProcess();
    let current_pid = process::GetCurrentProcessId();
    let open = |pid| {
        if pid == current_pid {
            current
        } else {
            process::OpenProcess(PROCESS_DUP_HANDLE, FALSE, pid)
        }
    };
    let dst = open(destination_pid);
    if dst.is_null() {
        return null_mut();
    }
    let src = open(source_pid);
    let mut result = null_mut();
    if !src.is_null() {
        if threads::DuplicateHandle(
            src,
            handle,
            dst,
            &mut result,
            access,
            FALSE,
            options | DUPLICATE_SAME_ACCESS,
        ) == FALSE
        {
            result = null_mut();
        }
        if src != current {
            threads::CloseHandle(src);
        }
    }
    if dst != current {
        threads::CloseHandle(dst);
    }
    result
}

pub unsafe extern "win64" fn SHAllocShared(data: LPCVOID, size: u32, pid: u32) -> HANDLE {
    let Some(total) = size.checked_add(HEADER) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    if !data.is_null() && !valid_buffer(data, size as usize, false) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return null_mut();
    }
    let section = file::CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        null_mut(),
        memory::PAGE_READWRITE,
        0,
        total,
        null(),
    );
    if section.is_null() {
        return null_mut();
    }
    let Ok(grant) = file::SharedOutput::acquire(section) else {
        threads::CloseHandle(section);
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    };
    grant.mark_shell_shared();
    let view = file::MapViewOfFile(section, FILE_MAP_READ_WRITE, 0, 0, 0);
    let mut result = null_mut();
    if !view.is_null() {
        view.cast::<u32>().write_unaligned(size);
        if !data.is_null() && size != 0 {
            ptr::copy_nonoverlapping(
                data.cast::<u8>(),
                view.cast::<u8>().add(HEADER as usize),
                size as usize,
            );
        }
        if file::UnmapViewOfFile(view) != FALSE {
            result = SHMapHandle(
                section,
                process::GetCurrentProcessId(),
                pid,
                FILE_MAP_ALL_ACCESS,
                DUPLICATE_SAME_ACCESS,
            );
        }
    }
    threads::CloseHandle(section);
    result
}

pub unsafe extern "win64" fn SHLockShared(handle: HANDLE, pid: u32) -> LPVOID {
    SHLockSharedEx(handle, pid, TRUE)
}

// SHLWAPI #510, SHCORE #183. The third argument requests write access.
// Read-only mappings must remain coherent with separately writable views.
pub(in crate::misc) unsafe extern "win64" fn SHLockSharedEx(
    handle: HANDLE,
    pid: u32,
    write: BOOL,
) -> LPVOID {
    if handle.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    let copy = SHMapHandle(
        handle,
        pid,
        process::GetCurrentProcessId(),
        if write != FALSE { FILE_MAP_ALL_ACCESS } else { FILE_MAP_READ },
        0,
    );
    if copy.is_null() {
        return null_mut();
    }
    if !matches!(file::mapping_size(copy), Some(n) if n >= u64::from(HEADER)) {
        threads::CloseHandle(copy);
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    // The section keeps separate, coherent views alive after the duplicate
    // and even the original handle have closed.
    let access = if write != FALSE { FILE_MAP_READ_WRITE } else { FILE_MAP_READ };
    let view = file::MapViewOfFile(copy, access, 0, 0, 0);
    threads::CloseHandle(copy);
    if view.is_null() {
        null_mut()
    } else {
        view.cast::<u8>().add(HEADER as usize).cast()
    }
}

pub unsafe extern "win64" fn SHUnlockShared(data: LPVOID) -> BOOL {
    // Wine backs up over the hidden DWORD before asking the system to
    // unmap the containing view. A stale address has no containing view.
    file::UnmapViewOfFile(data.cast::<u8>().wrapping_sub(HEADER as usize).cast())
}

// SHCORE #185 (SHLWAPI #641 on Win7+; Airesoft SHGetSizeShared).
// Reads the hidden 4-byte payload length stored by SHAllocShared right
// before the pointer returned by SHLockShared / SHLockSharedEx.
pub(in crate::misc) unsafe extern "win64" fn SHGetSizeShared(data: LPVOID) -> u32 {
    if data.is_null() {
        return 0;
    }
    let Some(header) = (data as usize).checked_sub(HEADER as usize) else {
        return 0;
    };
    let mut raw = [0u8; 4];
    if crate::crash::safe_read(header as u64, &mut raw) {
        u32::from_le_bytes(raw)
    } else {
        0
    }
}

pub unsafe extern "win64" fn SHFreeShared(handle: HANDLE, pid: u32) -> BOOL {
    if handle.is_null() {
        return TRUE;
    }
    let current = process::GetCurrentProcessId();
    if pid == current
        && (file::mapping_size(handle).is_none() || crate::handles::is_protected_from_close(handle))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let copy = SHMapHandle(
        handle,
        pid,
        current,
        FILE_MAP_ALL_ACCESS,
        DUPLICATE_CLOSE_SOURCE,
    );
    if copy.is_null() {
        FALSE
    } else {
        threads::CloseHandle(copy)
    }
}

const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_INSUFFICIENTMEMORY: HRESULT = 0x8003_0008u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;

// Unlike SHCreateMemStream, SHCreateStreamWrapper takes ownership of a
// caller-allocated heap block. Writes in the original extent operate in place.
struct Block(*mut u8);
impl Drop for Block {
    fn drop(&mut self) {
        unsafe { crate::heap::free(self.0.cast()) };
    }
}

struct Cursor {
    block: Block,
    capacity: usize,
    length: u32,
    position: u32,
}

impl Cursor {
    // A buffer may point inside the stream itself. Readability of the
    // containing page does not establish that the caller owns the tail.
    unsafe fn valid_buffer(&self, p: LPCVOID, count: u32, write: bool) -> bool {
        let offset = (p as usize).wrapping_sub(self.block.0 as usize);
        let limit = if offset <= self.capacity {
            Some(self.capacity - offset)
        } else {
            crate::heap::size(p.cast_mut())
        };
        !limit.is_some_and(|n| n < count as usize)
            && memory::inaccessible(p as usize, count as usize, write).is_none()
    }

    // Keep the old storage alive until any overlapping write has completed.
    // Newly allocated pages are zeroed by the heap even for large sparse seeks.
    unsafe fn resize(&mut self, length: u32) -> Result<Option<Block>, HRESULT> {
        let mut previous = None;
        if length as usize > self.capacity {
            let requested = length as usize;
            let mut capacity =
                requested.max(self.capacity.saturating_mul(2).min(u32::MAX as usize));
            let mut data = crate::heap::alloc(capacity, true);
            if data.is_null() && capacity != requested {
                capacity = requested;
                data = crate::heap::alloc(capacity, true);
            }
            if data.is_null() {
                return Err(STG_E_INSUFFICIENTMEMORY);
            }
            if self.length != 0 {
                ptr::copy_nonoverlapping(self.block.0, data.cast(), self.length as usize);
            }
            previous = Some(std::mem::replace(&mut self.block, Block(data.cast())));
            self.capacity = capacity;
        } else if length > self.length {
            ptr::write_bytes(
                self.block.0.add(self.length as usize),
                0,
                (length - self.length) as usize,
            );
        }
        self.length = length;
        Ok(previous)
    }
}

type Stream = *mut ComObj<Mutex<Cursor>>;

unsafe extern "win64" fn stream_qi(this: Stream, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    com::qi_helper(this, iid, out, &[com::IID_IStream])
}

unsafe extern "win64" fn stream_read(
    this: Stream,
    dst: LPVOID,
    count: u32,
    read: *mut u32,
) -> HRESULT {
    if !read.is_null() && !writable(read) {
        return STG_E_INVALIDPOINTER;
    }
    let mut cursor = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let n = count.min(cursor.length.saturating_sub(cursor.position));
    if n != 0 {
        if !cursor.valid_buffer(dst, n, true) {
            return STG_E_INVALIDPOINTER;
        }
        ptr::copy(
            cursor.block.0.add(cursor.position as usize),
            dst.cast(),
            n as usize,
        );
        cursor.position += n;
    }
    if !read.is_null() {
        read.write_unaligned(n);
    }
    // regstream.c returns S_OK for short reads, including EOF.
    S_OK
}

unsafe extern "win64" fn stream_write(
    this: Stream,
    src: LPCVOID,
    count: u32,
    written: *mut u32,
) -> HRESULT {
    let mut cursor = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(end) = cursor.position.checked_add(count) else {
        return STG_E_INSUFFICIENTMEMORY;
    };
    if (!written.is_null() && !writable(written)) || !cursor.valid_buffer(src, count, false) {
        return STG_E_INVALIDPOINTER;
    }
    let _previous = if end as usize > cursor.capacity {
        match cursor.resize(end) {
            Ok(old) => old,
            Err(hr) => return hr,
        }
    } else {
        None
    };
    if count != 0 {
        ptr::copy(
            src.cast::<u8>(),
            cursor.block.0.add(cursor.position as usize),
            count as usize,
        );
    }
    // In-place growth may read from spare capacity, including from the
    // hole itself. Zero the hole only after the overlapping copy is done.
    if cursor.position > cursor.length {
        ptr::write_bytes(
            cursor.block.0.add(cursor.length as usize),
            0,
            (cursor.position - cursor.length) as usize,
        );
    }
    cursor.length = cursor.length.max(end);
    cursor.position = end;
    if !written.is_null() {
        written.write_unaligned(count);
    }
    S_OK
}

unsafe extern "win64" fn stream_seek(
    this: Stream,
    offset: i64,
    origin: u32,
    position: *mut u64,
) -> HRESULT {
    let mut cursor = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = match origin {
        0 => 0,
        1 => cursor.position,
        2 => cursor.length,
        _ => return STG_E_INVALIDPARAMETER,
    };
    let Some(next) = i64::from(base).checked_add(offset).filter(|&p| p >= 0) else {
        return STG_E_INVALIDFUNCTION;
    };
    if !position.is_null() && !writable(position) {
        return STG_E_INVALIDPOINTER;
    }
    // Both Seek and SetSize keep only the low DWORD in this stream.
    cursor.position = next as u32;
    if !position.is_null() {
        position.write_unaligned(u64::from(cursor.position));
    }
    S_OK
}

unsafe extern "win64" fn stream_set_size(this: Stream, size: u64) -> HRESULT {
    let mut cursor = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match cursor.resize(size as u32) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn stream_copy_to(
    _this: Stream,
    _dst: LPVOID,
    _size: u64,
    read: *mut u64,
    written: *mut u64,
) -> HRESULT {
    // The Wine 12 regstream vtable explicitly rejects CopyTo and clears
    // both counts, unlike the separate SHCore IStream implementation.
    if (!read.is_null() && !writable(read)) || (!written.is_null() && !writable(written)) {
        return STG_E_INVALIDPOINTER;
    }
    if !read.is_null() {
        read.write_unaligned(0);
    }
    if !written.is_null() {
        written.write_unaligned(0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn stream_commit(_this: Stream, _flags: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_revert(_this: Stream) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_region(_this: Stream, _at: u64, _size: u64, _kind: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_stat(this: Stream, stat: *mut STATSTG, _flags: u32) -> HRESULT {
    if !writable(stat) {
        return STG_E_INVALIDPOINTER;
    }
    let cursor = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    stat.write_unaligned(STATSTG {
        ty: 2, // STGTY_STREAM
        cb_size: u64::from(cursor.length),
        grf_mode: 2, // STGM_READWRITE
        ..STATSTG::default()
    });
    S_OK
}

unsafe extern "win64" fn stream_clone(_this: Stream, out: *mut LPVOID) -> HRESULT {
    if !out.is_null() && !writable(out) {
        return STG_E_INVALIDPOINTER;
    }
    com::write_null_out(out);
    E_NOTIMPL
}

pub unsafe extern "win64" fn SHCreateStreamWrapper(
    data: *mut u8,
    length: u32,
    reserved: u32,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if reserved != 0 {
        return E_INVALIDARG;
    }
    // The CRT, SHAlloc, CoTaskMemAlloc and HeapAlloc share this allocator.
    // Refuse foreign or truncated blocks before assuming ownership.
    let capacity = if data.is_null() && length == 0 {
        0
    } else {
        match crate::heap::size(data.cast()) {
            Some(size)
                if size >= length as usize
                    && memory::inaccessible(data as usize, size, true).is_none() =>
            {
                size
            }
            _ => return E_INVALIDARG,
        }
    };
    static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        [
            stream_qi as *const () as usize,
            com::com_add_ref::<Mutex<Cursor>> as *const () as usize,
            com::com_release::<Mutex<Cursor>> as *const () as usize,
            stream_read as *const () as usize,
            stream_write as *const () as usize,
            stream_seek as *const () as usize,
            stream_set_size as *const () as usize,
            stream_copy_to as *const () as usize,
            stream_commit as *const () as usize,
            stream_revert as *const () as usize,
            stream_region as *const () as usize,
            stream_region as *const () as usize,
            stream_stat as *const () as usize,
            stream_clone as *const () as usize,
        ]
    });
    com::register_vtable_ptrs(table);
    // Allocate with the global Box layout used by ComObj::release. A failed
    // construction must leave the caller responsible for its buffer.
    let layout = std::alloc::Layout::new::<ComObj<Mutex<Cursor>>>();
    let stream = std::alloc::alloc(layout).cast::<ComObj<Mutex<Cursor>>>();
    if stream.is_null() {
        return E_OUTOFMEMORY;
    }
    stream.write(ComObj {
        vtbl: table.as_ptr(),
        refs: AtomicU32::new(1),
        inner: Mutex::new(Cursor {
            block: Block(data),
            capacity,
            length,
            position: 0,
        }),
    });
    out.write_unaligned(stream.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn named_and_fixed_exports_have_the_win64_entry_points() {
        let read: unsafe extern "win64" fn(LPVOID, *mut *mut u8) -> HRESULT = IStream_ReadPidl;
        let write: unsafe extern "win64" fn(LPVOID, *const u8) -> HRESULT = IStream_WritePidl;
        let dll = "shlwapi.dll";
        for (ord, name, entry) in [
            (7, "SHAllocShared", SHAllocShared as *const ()),
            (8, "SHLockShared", SHLockShared as *const ()),
            (9, "SHUnlockShared", SHUnlockShared as *const ()),
            (10, "SHFreeShared", SHFreeShared as *const ()),
            (
                168,
                "ConnectToConnectionPoint",
                ConnectToConnectionPoint as *const (),
            ),
            (172, "IUnknown_GetWindow", IUnknown_GetWindow as *const ()),
            (219, "QISearch", QISearch as *const ()),
            (512, "IStream_ReadPidl", read as *const ()),
            (513, "IStream_WritePidl", write as *const ()),
        ] {
            assert_eq!(crate::lookup(dll, name), Some(entry), "{name}");
            assert_eq!(crate::lookup_ordinal(dll, ord), Some(entry), "{ord}");
        }
        assert_eq!(
            crate::lookup(dll, "SHCreateStreamWrapper"),
            Some(SHCreateStreamWrapper as *const ())
        );
    }

    unsafe extern "win64" fn increment(this: *mut u8) -> u32 {
        let refs = this.add(8).cast::<u32>();
        let next = refs.read_unaligned() + 1;
        refs.write_unaligned(next);
        next
    }

    #[test]
    fn qi_uses_unaligned_table_offsets_and_refs_the_returned_interface() {
        unsafe {
            let vt = com::register_vtable([0, increment as *const () as usize]);
            let mut object = [0u8; 48];
            let first = object.as_mut_ptr().add(3);
            let second = object.as_mut_ptr().add(23);
            for p in [first, second] {
                p.cast::<*const usize>().write_unaligned(vt.as_ptr());
            }
            let mut iid_bytes = [0u8; 17];
            let iid = iid_bytes.as_mut_ptr().add(1).cast::<Guid>();
            iid.write_unaligned(SHELL_VIEW);
            let mut bytes = [0xcc_u8; 49];
            let tab = bytes.as_mut_ptr().add(1).cast::<QiTab>();
            tab.write_unaligned(QiTab {
                iid: &OLE_WINDOW,
                offset: 3,
            });
            tab.add(1).write_unaligned(QiTab { iid, offset: 23 });
            tab.add(2).write_unaligned(QiTab {
                iid: null(),
                offset: 0,
            });
            let mut output = [0xcc_u8; 10];
            let result = output.as_mut_ptr().add(1).cast::<LPVOID>();
            let obj = object.as_mut_ptr().cast();
            assert_eq!(QISearch(obj, tab.cast(), iid, result), S_OK);
            assert_eq!(result.read_unaligned(), second.cast());
            assert_eq!(QISearch(obj, tab.cast(), &com::IID_IUnknown, result), S_OK);
            assert_eq!(result.read_unaligned(), first.cast());
            assert_eq!(
                QISearch(obj, tab.cast(), &Guid::ZERO, result),
                E_NOINTERFACE
            );
            assert!(result.read_unaligned().is_null());
            assert_eq!(QISearch(obj, tab.cast(), iid, null_mut()), E_POINTER);
            assert_eq!(QISearch(obj, null(), iid, result), E_POINTER);
            for p in [first, second] {
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 1);
            }
            assert_eq!((output[0], output[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn shell_helpers_reject_truncated_heap_tables_and_variant_buffers() {
        unsafe {
            let object = crate::heap::alloc(size_of::<usize>(), true);
            let table = crate::heap::alloc(size_of::<QiTab>(), true).cast::<QiTab>();
            let short = crate::heap::alloc(7, true).cast::<u8>();
            assert!(!object.is_null() && !table.is_null() && !short.is_null());
            let mut out = object;
            table.write_unaligned(QiTab {
                iid: &OLE_WINDOW,
                offset: 8,
            });
            // A matching row with an out-of-range offset and a missing
            // terminator on a nonmatching lookup must both fail safely.
            for request in [&OLE_WINDOW, &SHELL_VIEW] {
                assert_eq!(QISearch(object, table.cast(), request, &mut out), E_POINTER);
                assert!(out.is_null());
            }
            assert_eq!(
                QISearch(object, table.cast(), &OLE_WINDOW, short.cast()),
                E_POINTER
            );
            assert!(matches!(query(short.cast(), &OLE_WINDOW), Err(E_POINTER)));
            assert_eq!(IConnectionPoint_OnChanged(short.cast(), 2), E_POINTER);
            assert_eq!(SHSkipJunction(short.cast(), &SHELL_VIEW), FALSE);
            assert_eq!(
                SHSimulateDrop(short.cast(), null_mut(), 0, null(), null_mut()),
                FALSE
            );
            let mut owner = 1usize as HWND;
            assert_eq!(IUnknown_GetWindow(short.cast(), &mut owner), E_POINTER);
            assert!(owner.is_null());
            assert!(matches!(
                returned_interface(S_OK, short.cast(), false),
                Err(E_POINTER)
            ));
            let mut params = [0xccu8; size_of::<DispParams>()];
            let mut variant = [0xccu8; VARIANT_SIZE];
            let list = [3u64, 0x1122_3344];
            assert_eq!(
                SHPackDispParamsV(params.as_mut_ptr().cast(), short, 1, list.as_ptr()),
                E_POINTER
            );
            assert_eq!(
                SHPackDispParamsV(
                    params.as_mut_ptr().cast(),
                    variant.as_mut_ptr(),
                    1,
                    short.cast()
                ),
                E_POINTER
            );
            assert_eq!(params, [0xcc; size_of::<DispParams>()]);
            assert_eq!(variant, [0xcc; VARIANT_SIZE]);
            assert_eq!(short.cast::<[u8; 7]>().read_unaligned(), [0; 7]);
            assert!(crate::heap::free(short.cast()));
            assert!(crate::heap::free(table.cast()));
            assert!(crate::heap::free(object));
        }
    }

    struct Site {
        supports: Guid,
        result: HRESULT,
        probes: AtomicU32,
    }

    unsafe extern "win64" fn site_qi(
        this: *mut ComObj<Site>,
        iid: *const Guid,
        out: *mut LPVOID,
    ) -> HRESULT {
        let site = ComObj::inner(this);
        let requested = iid.read_unaligned();
        let index = [OLE_WINDOW, SHELL_VIEW, INTERNET_SECURITY_MGR_SITE]
            .iter()
            .position(|g| *g == requested)
            .map_or(0, |i| i as u32 + 1);
        let prev = site.probes.load(Ordering::Relaxed);
        site.probes.store(prev * 10 + index, Ordering::Relaxed);
        com::qi_helper(this, iid, out, &[site.supports])
    }

    unsafe extern "win64" fn site_window(this: *mut ComObj<Site>, out: *mut HWND) -> HRESULT {
        out.write_unaligned(0x1234_5678_9abcusize as HWND);
        ComObj::inner(this).result
    }

    #[test]
    fn get_window_releases_the_first_matching_interface_even_on_failure() {
        unsafe {
            let vt = com::register_vtable([
                site_qi as *const () as usize,
                com::com_add_ref::<Site> as *const () as usize,
                com::com_release::<Site> as *const () as usize,
                site_window as *const () as usize,
            ]);
            let mut buf = [0xff_u8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<HWND>();
            for (supports, result, probes) in [
                (OLE_WINDOW, E_FAIL, 1),
                (SHELL_VIEW, S_OK, 12),
                (INTERNET_SECURITY_MGR_SITE, S_OK, 123),
                (Guid::ZERO, E_NOINTERFACE, 123),
            ] {
                let site = ComObj::new(
                    vt.as_ptr(),
                    Site {
                        supports,
                        result,
                        probes: AtomicU32::new(0),
                    },
                );
                assert_eq!(IUnknown_GetWindow(site.cast(), out), result);
                assert_eq!(
                    out.read_unaligned() as usize,
                    if result == S_OK { 0x1234_5678_9abc } else { 0 }
                );
                assert_eq!(ComObj::inner(site).probes.load(Ordering::Relaxed), probes);
                assert_eq!(ComObj::release(site), 0);
            }
            assert_eq!(IUnknown_GetWindow(null_mut(), out), E_FAIL);
            assert_eq!((buf[0], buf[9]), (0xff, 0xff));
        }
    }

    #[test]
    fn advise_transfers_one_point_and_unadvise_releases_the_sink() {
        unsafe {
            let iid = &com::IID_IStream;
            let core = com::ConnectionPointCore::new(*iid);
            let target = com::create_connection_point_container(vec![core.clone()]);
            let mut sink = null_mut();
            assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut sink), S_OK);
            let mut buf = [0xcc_u8; 15];
            let cookie = buf.as_mut_ptr().add(1).cast::<u32>();
            let point = buf.as_mut_ptr().add(6).cast::<LPVOID>();
            // Failure before Advise must leave the cookie alone.
            assert_eq!(
                ConnectToConnectionPoint(sink, &Guid::ZERO, TRUE, target, cookie, point),
                com::CONNECT_E_NOCONNECTION
            );
            assert!(point.read_unaligned().is_null());
            assert_eq!(cookie.read_unaligned(), 0xcccc_cccc);
            assert_eq!(
                ConnectToConnectionPoint(target, iid, TRUE, target, cookie, point),
                com::CONNECT_E_CANNOTCONNECT
            );
            assert_eq!(cookie.read_unaligned(), 0);
            assert_eq!(core.sink_count(), 0);
            let connect = crate::lookup_ordinal("shlwapi.dll", 168).unwrap() as usize;
            let call = |src: LPVOID, flag: u64, out: *mut LPVOID| {
                crate::call_guest8(
                    connect,
                    src as u64,
                    iid as *const Guid as u64,
                    flag,
                    target as u64,
                    cookie as u64,
                    out as u64,
                    0,
                    0,
                ) as HRESULT
            };
            assert_eq!(call(sink, 1, point), S_OK);
            let id = cookie.read_unaligned();
            assert_ne!(id, 0);
            assert_eq!(core.sink_count(), 1);
            let retained = point.read_unaligned();
            assert!(!retained.is_null());
            assert_eq!(call(null_mut(), 1u64 << 32, null_mut()), S_OK);
            assert_eq!(cookie.read_unaligned(), id);
            assert_eq!(core.sink_count(), 0);
            assert_eq!(com::com_call_release(retained), 0);
            assert_eq!(call(null_mut(), 0, point), com::CONNECT_E_NOCONNECTION);
            assert!(point.read_unaligned().is_null());
            assert_eq!(cookie.read_unaligned(), 0);
            assert_eq!(call(null_mut(), 1, point), E_FAIL);
            assert_eq!(com::com_call_release(target), 0);
            assert_eq!(com::com_call_release(sink), 0);
            assert_eq!((buf[0], buf[5], buf[14]), (0xcc, 0xcc, 0xcc));
        }
    }

    #[test]
    fn shared_sections_alias_across_views_and_survive_handle_close() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let mut src = *b"_abcd";
            let handle = SHAllocShared(src.as_ptr().add(1).cast(), 4, pid);
            assert!(!handle.is_null());
            // The requested size includes the hidden DWORD. The backing
            // pagefile section is independently rounded to a guest page.
            assert_eq!(file::mapping_size(handle), Some(8));
            assert_eq!(file::mapping_info(handle).map(|m| m.0), Some(4096));
            src.fill(0);
            let a = SHLockShared(handle, pid).cast::<u8>();
            let b = SHLockShared(handle, pid).cast::<u8>();
            assert!(!a.is_null() && !b.is_null() && a != b);
            assert_eq!(a.sub(4).cast::<u32>().read_unaligned(), 4);
            assert_eq!(a.cast::<[u8; 4]>().read_unaligned(), *b"abcd");
            a.add(1).write(b'Z');
            assert_eq!(b.cast::<[u8; 4]>().read_unaligned(), *b"aZcd");
            // NtUnmapViewOfSection accepts an address inside the view.
            assert_eq!(SHUnlockShared(a.add(1).cast()), TRUE);
            assert_eq!(SHUnlockShared(a.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            assert_eq!(SHFreeShared(handle, pid), TRUE);
            assert!(SHLockShared(handle, pid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SHFreeShared(handle, pid), FALSE);
            assert_eq!(b.cast::<[u8; 4]>().read_unaligned(), *b"aZcd");
            assert_eq!(SHUnlockShared(b.cast()), TRUE);
        }
    }

    #[test]
    fn readonly_shared_views_are_distinct_coherent_and_write_protected() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let section = SHAllocShared(b"abc".as_ptr().cast(), 3, pid);
            assert!(!section.is_null());
            let read = SHLockSharedEx(section, pid, FALSE).cast::<u8>();
            let write = SHLockSharedEx(section, pid, TRUE).cast::<u8>();
            assert!(!read.is_null() && !write.is_null() && read != write);
            assert!(valid_buffer(read, 3, false));
            assert!(!valid_buffer(read, 3, true));
            assert!(valid_buffer(write, 3, true));
            write.add(2).write(b'z');
            assert_eq!(SHFreeShared(section, pid), TRUE);
            assert_eq!(read.cast::<[u8; 3]>().read_unaligned(), *b"abz");
            assert_eq!(SHUnlockShared(read.cast()), TRUE);
            assert_eq!(SHUnlockShared(write.cast()), TRUE);
            assert!(SHLockSharedEx(section, pid, FALSE).is_null());
        }
    }

    #[test]
    fn page_padding_cannot_supply_a_missing_shared_header() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let short = file::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                memory::PAGE_READWRITE,
                0,
                HEADER - 1,
                null(),
            );
            assert!(!short.is_null());
            assert_eq!(file::mapping_size(short), Some(3));
            assert_eq!(file::mapping_info(short).map(|m| m.0), Some(4096));
            assert!(SHLockShared(short, pid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(threads::CloseHandle(short), TRUE);

            let empty = SHAllocShared(null(), 0, pid);
            assert!(!empty.is_null());
            assert_eq!(file::mapping_size(empty), Some(4));
            let view = SHLockShared(empty, pid);
            assert!(!view.is_null());
            assert_eq!(view.cast::<u32>().sub(1).read_unaligned(), 0);
            assert_eq!(SHUnlockShared(view), TRUE);
            assert_eq!(SHFreeShared(empty, pid), TRUE);
        }
    }

    #[test]
    fn shared_sections_validate_owners_and_handle_kind() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            let handle = SHAllocShared(null(), 5, pid);
            assert!(!handle.is_null());
            assert!(SHLockShared(handle, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SHFreeShared(handle, u32::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            let flags = crate::handles::HANDLE_FLAG_PROTECT_FROM_CLOSE;
            assert_eq!(threads::SetHandleInformation(handle, flags, flags), TRUE);
            assert_eq!(SHFreeShared(handle, pid), FALSE);
            assert_eq!(threads::SetHandleInformation(handle, flags, 0), TRUE);
            let view = SHLockShared(handle, pid);
            assert!(!view.is_null());
            assert_eq!(view.cast::<[u8; 5]>().read_unaligned(), [0; 5]);
            assert_eq!(SHUnlockShared(view), TRUE);
            assert_eq!(SHFreeShared(handle, pid), TRUE);
            let other = process::OpenProcess(0, FALSE, pid);
            assert!(!other.is_null());
            assert!(SHLockShared(other, pid).is_null());
            assert_eq!(SHFreeShared(other, pid), FALSE);
            assert_eq!(threads::CloseHandle(other), TRUE);
            assert!(SHAllocShared(null(), u32::MAX, pid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(SHAllocShared(ptr::dangling::<u8>().cast(), 4, pid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            let short = crate::heap::alloc(3, true);
            assert!(!short.is_null());
            assert!(SHAllocShared(short, 4, pid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert!(crate::heap::free(short));
            crate::teb::set_last_error(0xdead_beef);
            assert_eq!(SHFreeShared(null_mut(), pid), TRUE);
            assert_eq!(crate::teb::last_error(), 0xdead_beef);
        }
    }

    unsafe fn invoke(stream: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
        com::com_call_slot_raw(stream, slot, args).unwrap() as HRESULT
    }

    #[test]
    fn wrapper_owns_only_accepted_guest_heap_blocks() {
        unsafe {
            let data = crate::heap::alloc(3, true).cast::<u8>();
            assert!(!data.is_null());
            let mut stream = data.cast();
            assert_eq!(SHCreateStreamWrapper(data, 3, 1, &mut stream), E_INVALIDARG);
            assert!(stream.is_null());
            assert_eq!(SHCreateStreamWrapper(data, 4, 0, &mut stream), E_INVALIDARG);
            assert_eq!(SHCreateStreamWrapper(data, 3, 0, null_mut()), E_INVALIDARG);
            assert_eq!(
                SHCreateStreamWrapper(data.add(1), 2, 0, &mut stream),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateStreamWrapper(null_mut(), 1, 0, &mut stream),
                E_INVALIDARG
            );
            assert_eq!(crate::heap::size(data.cast()), Some(3));
            assert_eq!(SHCreateStreamWrapper(data, 3, 0, &mut stream), S_OK);
            let mut result = null_mut();
            for iid in [com::IID_IUnknown, com::IID_IStream] {
                assert_eq!(com::com_call_qi(stream, &iid, &mut result), S_OK);
                assert_eq!(result, stream);
                assert_eq!(com::com_call_release(result), 1);
            }
            assert_eq!(
                com::com_call_qi(stream, &com::IID_ISequentialStream, &mut result),
                E_NOINTERFACE
            );
            assert!(result.is_null());
            let short = crate::heap::alloc(2, true);
            assert!(!short.is_null());
            for address in [data.add(1) as u64, short as u64] {
                assert_eq!(invoke(stream, 4, &[address, 3, 0]), STG_E_INVALIDPOINTER);
                assert_eq!(invoke(stream, 3, &[address, 3, 0]), STG_E_INVALIDPOINTER);
            }
            assert!(crate::heap::free(short));
            assert_eq!(invoke(stream, 4, &[b"abc".as_ptr() as u64, 3, 0]), S_OK);
            assert_eq!(data.cast::<[u8; 3]>().read_unaligned(), *b"abc");
            assert_eq!(com::com_call_release(stream), 0);
            assert!(!crate::heap::is_ours(data.cast()));
        }
    }

    #[test]
    fn wrapper_handles_overlap_sparse_growth_short_reads_and_low_dword_sizes() {
        unsafe {
            let data = crate::heap::alloc(3, false).cast::<u8>();
            assert!(!data.is_null());
            data.cast::<[u8; 3]>().write_unaligned(*b"abc");
            let mut out = [0xcc_u8; 10];
            let slot = out.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(SHCreateStreamWrapper(data, 3, 0, slot), S_OK);
            let stream = slot.read_unaligned();
            assert!(!stream.is_null());
            let mut bytes = [0xcc_u8; 82];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            let pos = count.cast::<u64>();
            let stat = count.cast::<STATSTG>();
            assert_eq!(invoke(stream, 5, &[1, 0, 0]), S_OK);
            assert_eq!(invoke(stream, 4, &[data as u64, 2, count as u64]), S_OK);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(data.cast::<[u8; 3]>().read_unaligned(), *b"aab");
            assert_eq!(invoke(stream, 5, &[2, 2, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), 5);
            assert_eq!(invoke(stream, 4, &[data as u64, 3, count as u64]), S_OK);
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(invoke(stream, 12, &[stat as u64, 1]), S_OK);
            let info = stat.read_unaligned();
            assert_eq!((info.ty, info.grf_mode, info.cb_size), (2, 2, 8));
            assert!(info.pwcs_name.is_null());
            assert_eq!(invoke(stream, 5, &[1u64 << 32, 0, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), 0);
            assert_eq!(invoke(stream, 5, &[u64::MAX, 1, 0]), STG_E_INVALIDFUNCTION);
            assert_eq!(invoke(stream, 5, &[1, 3, 0]), STG_E_INVALIDPARAMETER);
            let mut read = [0xcc_u8; 9];
            let args = [read.as_mut_ptr() as u64, 9, count as u64];
            assert_eq!(invoke(stream, 3, &args), S_OK);
            assert_eq!(count.read_unaligned(), 8);
            assert_eq!(&read, b"aab\0\0aab\xcc");
            assert_eq!(invoke(stream, 3, &args), S_OK);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(invoke(stream, 6, &[(1u64 << 32) + 2]), S_OK);
            assert_eq!(invoke(stream, 5, &[0, 1, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), 8);
            assert_eq!(invoke(stream, 5, &[0, 2, pos as u64]), S_OK);
            assert_eq!(pos.read_unaligned(), 2);
            assert_eq!(invoke(stream, 5, &[u32::MAX as u64, 0, 0]), S_OK);
            assert_eq!(
                invoke(stream, 4, &[b"z".as_ptr() as u64, 1, 0]),
                STG_E_INSUFFICIENTMEMORY
            );
            assert_eq!(
                (bytes[0], bytes[81], out[0], out[9]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
            assert_eq!(com::com_call_release(stream), 0);
        }
    }

    #[test]
    fn wrapper_copies_from_spare_capacity_before_zeroing_a_sparse_gap() {
        unsafe {
            let data = crate::heap::alloc(8, false).cast::<u8>();
            assert!(!data.is_null());
            data.cast::<[u8; 8]>().write_unaligned(*b"abcdefgX");
            let mut stream = null_mut();
            assert_eq!(SHCreateStreamWrapper(data, 2, 0, &mut stream), S_OK);
            assert_eq!(invoke(stream, 5, &[4, 0, 0]), S_OK);
            assert_eq!(
                invoke(stream, 5, &[i64::MAX as u64, 1, 0]),
                STG_E_INVALIDFUNCTION
            );
            assert_eq!(invoke(stream, 4, &[data.add(2) as u64, 3, 0]), S_OK);
            assert_eq!(data.cast::<[u8; 8]>().read_unaligned(), *b"ab\0\0cdeX");
            let mut end = 0u64;
            assert_eq!(invoke(stream, 5, &[0, 2, &mut end as *mut _ as u64]), S_OK);
            assert_eq!(end, 7);
            assert_eq!(com::com_call_release(stream), 0);
        }
    }

    #[test]
    fn wrapper_reports_regstream_unsupported_operations() {
        unsafe {
            let mut stream = null_mut();
            assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut stream), S_OK);
            let mut read = u64::MAX;
            let mut written = u64::MAX;
            assert_eq!(
                invoke(
                    stream,
                    7,
                    &[
                        0,
                        1,
                        &mut read as *mut u64 as u64,
                        &mut written as *mut u64 as u64
                    ]
                ),
                E_NOTIMPL
            );
            assert_eq!((read, written), (0, 0));
            for method in 8..12 {
                assert_eq!(invoke(stream, method, &[0, 0, 0]), E_NOTIMPL);
            }
            let mut clone = stream;
            assert_eq!(
                invoke(stream, 13, &[&mut clone as *mut LPVOID as u64]),
                E_NOTIMPL
            );
            assert!(clone.is_null());
            assert_eq!(invoke(stream, 7, &[0, 0, 1, 0]), STG_E_INVALIDPOINTER);
            assert_eq!(invoke(stream, 13, &[1]), STG_E_INVALIDPOINTER);
            assert_eq!(invoke(stream, 12, &[0, 0]), STG_E_INVALIDPOINTER);
            assert_eq!(invoke(stream, 4, &[0, 3, 0]), STG_E_INVALIDPOINTER);
            assert_eq!(com::com_call_release(stream), 0);
        }
    }

    #[test]
    fn unnamed_helpers_resolve_by_ordinal_only() {
        macro_rules! ordinal {
            ($($slot:literal => $entry:ident),+ $(,)?) => {$(
                assert_eq!(crate::lookup_ordinal("shlwapi.dll", $slot), Some($entry as *const ()), stringify!($entry));
                assert!(crate::lookup("shlwapi.dll", stringify!($entry)).is_none());
                assert!(crate::lookup("shlwapi.dll", concat!("#", stringify!($slot))).is_none());
            )+}
        }
        ordinal!(
            11 => SHMapHandle,
            163 => IUnknown_QueryStatus,
            200 => MayQSForward,
            201 => MayExecForward,
            202 => IsQSForward,
            164 => IUnknown_Exec,
            166 => SHIsEmptyStream,
            171 => SHIsSameObject,
            173 => IUnknown_SetOwner,
            175 => IUnknown_GetClassID,
            186 => SHSimulateDrop,
            187 => SHLoadFromPropertyBag,
            188 => IUnknown_TranslateAcceleratorOCS,
            189 => IUnknown_OnFocusOCS,
            190 => IUnknown_HandleIRestrict,
            267 => SHWeakQueryInterface,
            268 => SHWeakReleaseInterface,
            279 => SHInvokeDefaultCommand,
            281 => SHPackDispParamsV,
            282 => SHPackDispParams,
            283 => IConnectionPoint_InvokeWithCancel,
            284 => IConnectionPoint_SimpleInvoke,
            285 => IConnectionPoint_OnChanged,
            286 => IUnknown_CPContainerInvokeParam,
            287 => IUnknown_CPContainerOnChanged,
            355 => IUnknown_EnableModeless,
            363 => SHInvokeCommand,
            404 => IShellFolder_EnumObjects,
            476 => SHGetObjectCompatFlags,
            478 => IUnknown_TranslateAcceleratorIO,
            479 => IUnknown_UIActivateIO,
            481 => IUnknown_HasFocusIO,
            484 => IUnknown_QueryServiceExec,
            496 => SHPropertyBag_ReadLONG,
            509 => IUnknown_OnFocusChangeIS,
            514 => IUnknown_ProfferService,
            538 => IUnknown_QueryServiceForWebBrowserApp,
        );
        let skip: unsafe extern "win64" fn(LPVOID, *const Guid) -> BOOL = SHSkipJunction;
        assert_eq!(
            crate::lookup("shlwapi.dll", "SHSkipJunction"),
            Some(skip as *const ())
        );
    }

    #[test]
    fn map_handle_preserves_access_and_closes_source_only_when_asked() {
        unsafe {
            let pid = process::GetCurrentProcessId();
            crate::teb::set_last_error(0xbaad_f00d);
            assert!(SHMapHandle(null_mut(), pid, pid, 0, 0).is_null());
            assert_eq!(crate::teb::last_error(), 0xbaad_f00d);
            let original = SHAllocShared(b"abc".as_ptr().cast(), 3, pid);
            assert!(!original.is_null());
            let copy = SHMapHandle(original, pid, pid, 0, 0);
            assert!(!copy.is_null() && original != copy);
            assert_eq!(file::mapping_size(original), Some(7));
            assert_eq!(file::mapping_info(original).map(|m| m.0), Some(4096));
            let moved = SHMapHandle(copy, pid, pid, 0, DUPLICATE_CLOSE_SOURCE);
            assert!(!moved.is_null() && moved != copy);
            assert!(file::mapping_size(copy).is_none());
            let view = SHLockShared(moved, pid);
            assert!(!view.is_null());
            assert_eq!(view.cast::<u32>().sub(1).read_unaligned(), 3);
            assert_eq!(view.cast::<[u8; 3]>().read_unaligned(), *b"abc");
            assert_eq!(SHUnlockShared(view), TRUE);
            assert_eq!(SHFreeShared(original, pid), TRUE);
            assert_eq!(SHFreeShared(moved, pid), TRUE);
        }
    }

    #[test]
    fn packed_dispatch_arguments_use_reverse_order_and_tag_specific_widths() {
        unsafe {
            let mut va = [0u8; 81];
            let args = va.as_mut_ptr().add(1).cast::<u64>();
            args.cast::<[u64; 10]>().write_unaligned([
                0,
                0xffff_ffff_8000_0042,
                11,
                u64::MAX,
                9,
                0x1234_5678_9abc,
                0x4003,
                0x2345_6789_abcd,
                8,
                0x3456_789a_bcde,
            ]);
            let mut params = [0xccu8; 26];
            let mut variants = [0xccu8; 122];
            let out = params.as_mut_ptr().add(1).cast::<DispParams>();
            let data = variants.as_mut_ptr().add(1);
            assert_eq!(SHPackDispParamsV(out.cast(), data, 5, args), S_OK);
            let p = out.read_unaligned();
            assert_eq!(p.values, data);
            assert!(p.named_ids.is_null());
            assert_eq!((p.count, p.named_count), (5, 0));
            for (index, (tag, value)) in [
                (8u16, 0x3456_789a_bcdeu64),
                (0x4003, 0x2345_6789_abcd),
                (9, 0x1234_5678_9abc),
                (11, 0xcccc_cccc_cccc_ffff),
                (3, 0xcccc_cccc_8000_0042),
            ]
            .into_iter()
            .enumerate()
            {
                let ptr = data.add(index * VARIANT_SIZE);
                assert_eq!(ptr.cast::<u16>().read_unaligned(), tag);
                assert_eq!(ptr.add(2).cast::<[u8; 6]>().read_unaligned(), [0xcc; 6]);
                assert_eq!(ptr.add(8).cast::<u64>().read_unaligned(), value);
            }
            assert_eq!(
                [params[0], params[25], variants[0], variants[121]],
                [0xcc; 4]
            );
            assert_eq!(
                SHPackDispParamsV(out.cast(), null_mut(), 1, args),
                E_POINTER
            );
            assert_eq!(SHPackDispParamsV(out.cast(), data, 1, null()), E_POINTER);
            assert_eq!(SHPackDispParamsV(out.cast(), null_mut(), 0, null()), S_OK);
            assert_eq!(out.read_unaligned().count, 0);
        }
    }

    #[test]
    fn dispatch_receives_empty_and_reversed_variants_and_all_nine_invoke_slots() {
        unsafe extern "win64" fn qi(
            this: *mut ComObj<AtomicU32>,
            iid: *const Guid,
            out: *mut LPVOID,
        ) -> HRESULT {
            com::qi_helper(this, iid, out, &[com::IID_IDispatch])
        }
        unsafe extern "win64" fn dispatch(
            this: *mut ComObj<AtomicU32>,
            id: i32,
            iid: *const Guid,
            locale: u32,
            flags: u16,
            params: *const DispParams,
            result: LPVOID,
            exception: LPVOID,
            error: *mut u32,
        ) -> HRESULT {
            if iid.is_null()
                || iid.read_unaligned() != Guid::ZERO
                || locale != 0
                || flags != 1
                || params.is_null()
                || !result.is_null()
                || !exception.is_null()
                || !error.is_null()
            {
                return E_INVALIDARG;
            }
            let p = params.read_unaligned();
            if !p.named_ids.is_null() || p.named_count != 0 {
                return E_INVALIDARG;
            }
            let v = p.values;
            let bit = match id {
                -9 if p.count == 0 && v.is_null() => 1,
                -8 if p.count == 0 && v.is_null() => 8,
                17 | 18
                    if p.count == 2
                        && !v.is_null()
                        && v.cast::<u16>().read_unaligned() == 11
                        && v.add(8).cast::<i16>().read_unaligned() == -1
                        && v.add(VARIANT_SIZE).cast::<u16>().read_unaligned() == VT_I4
                        && v.add(VARIANT_SIZE + 8).cast::<i32>().read_unaligned() == -42 =>
                {
                    if id == 17 {
                        2
                    } else {
                        4
                    }
                }
                _ => return E_INVALIDARG,
            };
            ComObj::inner(this).fetch_or(bit, Ordering::Relaxed);
            E_FAIL // The helper ignores individual sink failures.
        }
        unsafe {
            let vt = com::register_vtable([
                qi as *const () as usize,
                com::com_add_ref::<AtomicU32> as *const () as usize,
                com::com_release::<AtomicU32> as *const () as usize,
                0,
                0,
                0,
                dispatch as *const () as usize,
            ]);
            let sink = ComObj::new(vt.as_ptr(), AtomicU32::new(0));
            let iid = &com::IID_IDispatch;
            let core = com::ConnectionPointCore::new(*iid);
            let target = com::create_connection_point_container(vec![core.clone()]);
            let mut point = null_mut();
            let mut cookie = 0u32;
            assert_eq!(
                ConnectToConnectionPoint(sink.cast(), iid, TRUE, target, &mut cookie, &mut point),
                S_OK
            );
            assert_eq!(IConnectionPoint_SimpleInvoke(point, -9, null_mut()), S_OK);
            assert_eq!(
                IConnectionPoint_InvokeWithCancel(point, -8, null_mut(), 0, 0),
                S_OK
            );
            assert_eq!(
                IConnectionPoint_InvokeWithCancel(null_mut(), -8, null_mut(), 0, 0),
                E_NOINTERFACE
            );
            let mut params = [0xccu8; 26];
            let mut variants = [0xccu8; 50];
            let p = params.as_mut_ptr().add(1);
            let v = variants.as_mut_ptr().add(1);
            let n = (-42i32) as u32 as u64;
            let pack = [p as u64, v as u64, 2, 3, n, 11, u64::MAX, 0, 0, 0, 0, 0];
            assert_eq!(
                crate::call_guest12(SHPackDispParams as *const () as usize, pack).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(IConnectionPoint_SimpleInvoke(point, 17, p.cast()), S_OK);
            variants.fill(0xcc);
            let args = [
                target as u64,
                iid as *const Guid as u64,
                18,
                v as u64,
                2,
                3,
                n,
                11,
                u64::MAX,
                0,
                0,
                0,
            ];
            assert_eq!(
                crate::call_guest12(IUnknown_CPContainerInvokeParam as *const () as usize, args)
                    .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(ComObj::inner(sink).load(Ordering::Relaxed), 15);
            assert_eq!(
                [params[0], params[25], variants[0], variants[49]],
                [0xcc; 4]
            );
            assert_eq!(
                ConnectToConnectionPoint(null_mut(), iid, FALSE, target, &mut cookie, null_mut()),
                S_OK
            );
            assert_eq!(core.sink_count(), 0);
            assert_eq!(com::com_call_release(point), 0);
            assert_eq!(com::com_call_release(target), 0);
            assert_eq!(ComObj::release(sink), 0);
        }
    }

    // An actual IUnknown with recording methods. Each test chooses one
    // interface and can inspect slot order, Win64 arguments, and references.
    type Args = [u64; 5];
    type Object = *mut ComObj<Probe>;
    type Handler = unsafe fn(usize, Args, usize) -> HRESULT;
    struct Probe {
        iid: Guid,
        calls: Mutex<Vec<(usize, Args)>>,
        handler: Handler,
        context: usize,
    }
    unsafe extern "win64" fn probe_qi(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        com::qi_helper(this, iid, out, &[ComObj::inner(this).iid])
    }
    unsafe extern "win64" fn record<const SLOT: usize>(
        this: Object,
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
    ) -> HRESULT {
        let probe = ComObj::inner(this);
        let args = [a, b, c, d, e];
        probe
            .calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((SLOT, args));
        (probe.handler)(SLOT, args, probe.context)
    }
    fn probe(iid: Guid, handler: Handler, context: usize) -> Object {
        static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
        let table = com::register_vtable_once(&TABLE, || {
            [
                probe_qi as *const () as usize,
                com::com_add_ref::<Probe> as *const () as usize,
                com::com_release::<Probe> as *const () as usize,
                record::<3> as *const () as usize,
                record::<4> as *const () as usize,
                record::<5> as *const () as usize,
                record::<6> as *const () as usize,
                record::<7> as *const () as usize,
                record::<8> as *const () as usize,
                record::<9> as *const () as usize,
                record::<10> as *const () as usize,
                0,
                record::<12> as *const () as usize,
                record::<13> as *const () as usize,
            ]
        });
        ComObj::new(
            table,
            Probe {
                iid,
                calls: Mutex::new(vec![]),
                handler,
                context,
            },
        )
    }
    unsafe fn calls(obj: Object) -> Vec<(usize, Args)> {
        ComObj::inner(obj).calls.lock().unwrap().clone()
    }
    unsafe fn reject(_: usize, _: Args, _: usize) -> HRESULT {
        E_FAIL
    }

    #[test]
    fn forward_filters_groups_before_calling_a_target_and_preserves_spare_slots() {
        unsafe {
            let mut raw = [0xacu8; 18];
            let ids = raw.as_mut_ptr().add(1).cast::<u32>();
            ids.write_unaligned(12);
            ids.add(2).write_unaligned(22);
            assert_eq!(IsQSForward(null(), 1, ids), 1);
            assert_eq!(IsQSForward(null(), 1, ids.add(2)), 2);
            assert_eq!(IsQSForward(null(), 2, ids), 3);
            assert_eq!(IsQSForward(null(), 0, null()), OLECMDERR_E_NOTSUPPORTED);
            assert_eq!(
                IsQSForward(null(), u32::MAX, null()),
                OLECMDERR_E_NOTSUPPORTED
            );
            assert_eq!(IsQSForward(null(), 1, null()), E_POINTER);
            assert_eq!(IsQSForward(&Guid::ZERO, 2, ids), OLECMDERR_E_UNKNOWNGROUP);
            assert_eq!(
                IsQSForward(&CGID_EXPLORER, 2, ids),
                OLECMDERR_E_NOTSUPPORTED
            );
            ids.add(2).write_unaligned(42);
            assert_eq!(IsQSForward(null(), 2, ids), OLECMDERR_E_NOTSUPPORTED);
            assert_eq!(IsQSForward(&CGID_EXPLORER, 2, ids), 1);
            let target = probe(OLE_COMMAND_TARGET, reject, 0);
            let input = 0x1234_5678_9abcusize as LPVOID;
            let output = 0x2345_6789_abcdusize as LPVOID;
            let group = &CGID_EXPLORER as *const Guid;
            let unchanged = raw;
            assert_eq!(
                MayQSForward(target.cast(), 0, group, 2, ids, output),
                OLECMDERR_E_NOTSUPPORTED
            );
            assert_eq!(
                MayExecForward(target.cast(), 1, group, 10, 7, input, output),
                OLECMDERR_E_NOTSUPPORTED
            );
            assert!(calls(target).is_empty());
            assert_eq!(
                MayQSForward(target.cast(), 1, group, 2, ids, output),
                E_FAIL
            );
            assert_eq!(
                MayExecForward(target.cast(), 1, group, 44, 7, input, output),
                E_FAIL
            );
            assert_eq!(
                calls(target),
                [
                    (3, [group as u64, 2, ids as u64, output as u64, 0]),
                    (4, [group as u64, 44, 7, input as u64, output as u64])
                ]
            );
            assert_eq!(raw, unchanged);
            assert_eq!(ComObj::release(target), 0);
        }
    }

    #[test]
    fn command_target_receives_all_arguments_directly_and_through_services() {
        unsafe fn query_service(slot: usize, a: Args, target: usize) -> HRESULT {
            if slot != 3 || a[0] == 0 || a[1] == 0 || a[2] == 0 {
                return E_POINTER;
            }
            let sid = (a[0] as *const Guid).read_unaligned();
            let iid = (a[1] as *const Guid).read_unaligned();
            if !((iid == OLE_COMMAND_TARGET && sid == SHELL_VIEW)
                || (iid == PROFFER_SERVICE && sid == PROFFER_SERVICE)
                || (iid == com::IID_IUnknown && sid == WEB_BROWSER_APP))
            {
                return E_NOINTERFACE;
            }
            com::com_call_qi(target as LPVOID, &iid, a[2] as *mut LPVOID)
        }
        unsafe fn proffer(slot: usize, a: Args, _: usize) -> HRESULT {
            if slot == 3 && a[1] != 0 && a[2] != 0 {
                (a[2] as *mut u32).write_unaligned(0xfedc_ba98);
                S_OK
            } else {
                E_FAIL
            }
        }
        unsafe {
            let provider = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
            let target = probe(OLE_COMMAND_TARGET, reject, 0);
            let service = probe(provider, query_service, target as usize);
            let source = service.cast();
            let group = &SHELL_SERVICE as *const Guid;
            let input = 0x1234_5678_9abcusize as LPVOID;
            let output = 0x2345_6789_abcdusize as LPVOID;
            assert_eq!(
                IUnknown_QueryStatus(target.cast(), group, 3, input, output),
                E_FAIL
            );
            assert_eq!(
                IUnknown_Exec(target.cast(), group, 44, 7, input, output),
                E_FAIL
            );
            assert_eq!(
                IUnknown_QueryServiceExec(source, &SHELL_VIEW, group, 45, 9, input, output),
                E_FAIL
            );
            assert_eq!(
                IUnknown_QueryServiceExec(source, &Guid::ZERO, group, 45, 9, input, output),
                E_NOINTERFACE
            );
            assert_eq!(
                calls(target),
                [
                    (3, [group as u64, 3, input as u64, output as u64, 0]),
                    (4, [group as u64, 44, 7, input as u64, output as u64]),
                    (4, [group as u64, 45, 9, input as u64, output as u64])
                ]
            );
            let mut out = null_mut();
            assert_eq!(
                IUnknown_QueryServiceForWebBrowserApp(source, &com::IID_IUnknown, &mut out),
                S_OK
            );
            assert_eq!(out, target.cast());
            assert_eq!(com::com_call_release(out), 1);
            assert_eq!(ComObj::release(service), 0);
            assert_eq!(ComObj::release(target), 0);
            let target = probe(PROFFER_SERVICE, proffer, 0);
            let service = probe(provider, query_service, target as usize);
            let mut buf = [0u8; 5];
            let cookie = buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                IUnknown_ProfferService(service.cast(), &SHELL_VIEW, service.cast(), cookie),
                S_OK
            );
            assert_eq!(cookie.read_unaligned(), 0xfedc_ba98);
            assert_eq!(
                IUnknown_ProfferService(service.cast(), &SHELL_VIEW, null_mut(), cookie),
                E_FAIL
            );
            assert_eq!(cookie.read_unaligned(), 0);
            assert_eq!(calls(target)[1], (4, [0xfedc_ba98, 0, 0, 0, 0]));
            assert_eq!(ComObj::release(service), 0);
            assert_eq!(ComObj::release(target), 0);
        }
    }

    #[test]
    fn weak_reference_pair_balances_both_objects_and_compares_identity() {
        unsafe {
            let outer = probe(SHELL_VIEW, reject, 0);
            let inner = probe(INPUT_OBJECT, reject, 0);
            let a = outer.cast();
            let b = inner.cast();
            assert_eq!(SHIsSameObject(a, a), TRUE);
            assert_eq!(SHIsSameObject(a, b), FALSE);
            assert_eq!(SHIsSameObject(a, null_mut()), FALSE);
            assert_eq!(ComObj::add_ref(outer), 2);
            let mut out = a;
            assert_eq!(
                SHWeakQueryInterface(a, b, &SHELL_VIEW, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!((ComObj::ref_count(outer), ComObj::ref_count(inner)), (2, 1));
            assert_eq!(SHWeakQueryInterface(a, b, &INPUT_OBJECT, &mut out), S_OK);
            assert_eq!(out, b);
            assert_eq!((ComObj::ref_count(outer), ComObj::ref_count(inner)), (1, 2));
            SHWeakReleaseInterface(a, &mut out);
            assert!(out.is_null());
            SHWeakReleaseInterface(a, &mut out);
            assert_eq!((ComObj::ref_count(outer), ComObj::ref_count(inner)), (2, 1));
            assert_eq!(ComObj::release(outer), 1);
            assert_eq!(ComObj::release(outer), 0);
            assert_eq!(ComObj::release(inner), 0);
        }
    }

    #[test]
    fn input_and_site_helpers_use_inherited_vtable_slots() {
        unsafe {
            let msg = 0x3456_789a_bcdeusize as LPVOID;
            let input = probe(INPUT_OBJECT, reject, 0);
            assert_eq!(IUnknown_UIActivateIO(input.cast(), TRUE, msg), E_FAIL);
            assert_eq!(IUnknown_HasFocusIO(input.cast()), E_FAIL);
            assert_eq!(IUnknown_TranslateAcceleratorIO(input.cast(), msg), E_FAIL);
            assert_eq!(IUnknown_OnFocusOCS(input.cast(), TRUE), E_NOINTERFACE);
            assert_eq!(
                calls(input),
                [
                    (3, [1, msg as u64, 0, 0, 0]),
                    (4, [0; 5]),
                    (5, [msg as u64, 0, 0, 0, 0])
                ]
            );
            let site = probe(INPUT_OBJECT_SITE, reject, 0);
            assert_eq!(
                IUnknown_OnFocusChangeIS(site.cast(), input.cast(), TRUE),
                E_FAIL
            );
            assert_eq!(calls(site), [(3, [input as u64, 1, 0, 0, 0])]);
            assert_eq!(ComObj::release(site), 0);
            assert_eq!(ComObj::release(input), 0);
            let site = probe(OLE_CONTROL_SITE, reject, 0);
            assert_eq!(
                IUnknown_TranslateAcceleratorOCS(site.cast(), msg, 5),
                E_FAIL
            );
            assert_eq!(IUnknown_OnFocusOCS(site.cast(), TRUE), E_FAIL);
            assert_eq!(
                calls(site),
                [(7, [msg as u64, 5, 0, 0, 0]), (8, [1, 0, 0, 0, 0])]
            );
            assert_eq!(ComObj::release(site), 0);
            let site = probe(SHELL_SERVICE, reject, 0);
            assert_eq!(IUnknown_SetOwner(site.cast(), msg), E_FAIL);
            assert_eq!(calls(site), [(3, [msg as u64, 0, 0, 0, 0])]);
            assert_eq!(ComObj::release(site), 0);
            for (iid, slot) in [
                (guid("00000117-0000-0000-c000-000000000046"), 9),
                (guid("00000116-0000-0000-c000-000000000046"), 13),
                (guid("000214e2-0000-0000-c000-000000000046"), 9),
                (INTERNET_SECURITY_MGR_SITE, 4),
                (guid("bd3f23c0-d43e-11cf-893b-00aa00bdce1a"), 8),
            ] {
                let site = probe(iid, reject, 0);
                assert_eq!(IUnknown_EnableModeless(site.cast(), TRUE), S_OK);
                assert_eq!(calls(site), [(slot, [1, 0, 0, 0, 0])]);
                assert_eq!(ComObj::release(site), 0);
            }
        }
    }

    #[test]
    fn persistence_fallback_and_skip_binding_release_every_interface() {
        unsafe fn persist(slot: usize, a: Args, _: usize) -> HRESULT {
            if slot != 3 || a[0] == 0 {
                return E_FAIL;
            }
            (a[0] as *mut Guid).write_unaligned(SHELL_SERVICE);
            S_OK
        }
        unsafe fn binding(slot: usize, a: Args, context: usize) -> HRESULT {
            if slot != 10
                || a[0] == 0
                || a[1] == 0
                || crate::strings::from_wide(a[0] as *const u16) != "Skip Binding CLSID"
            {
                return E_FAIL;
            }
            com::com_call_add_ref(context as LPVOID);
            (a[1] as *mut LPVOID).write_unaligned(context as LPVOID);
            S_OK
        }
        unsafe {
            let folder = probe(PERSIST_FOLDER, persist, 0);
            let mut raw = [0xa5u8; 18];
            let id = raw.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(IUnknown_GetClassID(folder.cast(), id), S_OK);
            assert_eq!(id.read_unaligned(), SHELL_SERVICE);
            let ctx = probe(Guid::ZERO, binding, folder as usize);
            assert_eq!(SHSkipJunction(ctx.cast(), id), TRUE);
            assert_eq!(SHSkipJunction(ctx.cast(), &SHELL_VIEW), FALSE);
            assert_eq!(SHSkipJunction(null_mut(), id), FALSE);
            assert_eq!(IUnknown_GetClassID(null_mut(), id), E_FAIL);
            assert_eq!(id.read_unaligned(), Guid::ZERO);
            assert_eq!([raw[0], raw[17]], [0xa5; 2]);
            assert_eq!(ComObj::release(ctx), 0);
            assert_eq!(ComObj::release(folder), 0);
        }
    }

    #[test]
    fn bag_read_requests_i4_and_preserves_output_on_wrong_variant() {
        unsafe fn read(slot: usize, a: Args, vt: usize) -> HRESULT {
            let value = a[1] as *mut u64;
            if slot != 3
                || a[0] == 0
                || value.is_null()
                || a[2] != 0
                || value.read_unaligned() as u16 != VT_I4
            {
                return E_FAIL;
            }
            value.write_unaligned(vt as u64);
            value.add(1).write_unaligned((-777i32) as u32 as u64);
            S_OK
        }
        unsafe {
            let name = crate::strings::to_wide_z("number");
            let mut bytes = [0xa5u8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<i32>();
            let valid = probe(Guid::ZERO, read, 3);
            let other = probe(Guid::ZERO, read, 11);
            assert_eq!(
                SHPropertyBag_ReadLONG(valid.cast(), name.as_ptr(), out),
                S_OK
            );
            assert_eq!(out.read_unaligned(), -777);
            assert_eq!(
                SHPropertyBag_ReadLONG(other.cast(), name.as_ptr(), out),
                0x8002_0008u32 as i32
            );
            assert_eq!(out.read_unaligned(), -777);
            assert_eq!([bytes[0], bytes[5]], [0xa5; 2]);
            let persist = probe(PERSIST_PROPERTY_BAG, reject, 0);
            assert_eq!(
                SHLoadFromPropertyBag(persist.cast(), valid.cast()),
                E_FAIL as u32
            );
            assert_eq!(calls(persist), [(5, [valid as u64, 0, 0, 0, 0])]);
            assert_eq!(ComObj::release(persist), 0);
            assert_eq!(ComObj::release(other), 0);
            assert_eq!(ComObj::release(valid), 0);
        }
    }

    #[test]
    fn drag_drop_passes_a_packed_point_and_follows_the_returned_effect() {
        unsafe fn drag(slot: usize, a: Args, effect: usize) -> HRESULT {
            if slot == 3 && a[3] != 0 {
                (a[3] as *mut u32).write_unaligned(effect as u32);
            }
            S_OK
        }
        unsafe {
            let mut point = [0u8; 9];
            let coords = point.as_mut_ptr().add(1).cast::<u64>();
            coords.write_unaligned(0xffab_cdef_1234_5678);
            let data = 0x1234_5678_9abcusize as LPVOID;
            for effect in [2usize, 0] {
                let target = probe(Guid::ZERO, drag, effect);
                let mut changed = 7u32;
                let expected = if effect == 0 { TRUE } else { S_OK };
                assert_eq!(
                    SHSimulateDrop(target.cast(), data, 4, coords, &mut changed),
                    expected
                );
                assert_eq!(changed, effect as u32);
                let args = [
                    data as u64,
                    4,
                    coords.read_unaligned(),
                    &mut changed as *mut u32 as u64,
                    0,
                ];
                assert_eq!(
                    calls(target),
                    [(3, args), if effect == 0 { (5, [0; 5]) } else { (6, args) }]
                );
                assert_eq!(ComObj::release(target), 0);
            }
            let folder = probe(Guid::ZERO, reject, 0);
            let mut enumerator = null_mut();
            assert_eq!(
                IShellFolder_EnumObjects(folder.cast(), data, 0x60, &mut enumerator),
                E_FAIL
            );
            assert_eq!(
                calls(folder),
                [(
                    4,
                    [
                        data as u64,
                        0x60,
                        &mut enumerator as *mut LPVOID as u64,
                        0,
                        0
                    ]
                )]
            );
            assert_eq!(ComObj::release(folder), 0);
        }
    }

    #[test]
    fn shell_commands_acquire_the_child_menu_translate_ids_and_always_release_resources() {
        use crate::user32::misc::{AppendMenuW, IsMenu, SetMenuDefaultItem};
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Folder {
            table: *const usize,
            menu: LPVOID,
            owner: HWND,
            child: *const u8,
        }
        unsafe extern "win64" fn get_ui(
            this: *const Folder,
            owner: HWND,
            count: u32,
            children: *const *const u8,
            iid: *const Guid,
            reserved: *mut u32,
            out: *mut LPVOID,
        ) -> HRESULT {
            let state = this.read_unaligned();
            if owner != state.owner
                || count != 1
                || children.is_null()
                || children.read_unaligned() != state.child
                || iid.is_null()
                || iid.read_unaligned() != CONTEXT_MENU
                || !reserved.is_null()
                || out.is_null()
            {
                return E_INVALIDARG;
            }
            if state.menu.is_null() {
                return E_NOINTERFACE;
            }
            com::com_call_add_ref(state.menu);
            out.write_unaligned(state.menu);
            S_OK
        }
        struct Result {
            query: HRESULT,
            default: bool,
            invoke: HRESULT,
            popup: usize,
            info: Option<CommandInfo>,
        }
        unsafe fn context(slot: usize, args: Args, state: usize) -> HRESULT {
            let state = &mut *(state as *mut Result);
            match slot {
                3 => {
                    state.popup = args[0] as usize;
                    if state.query < 0 {
                        return state.query;
                    }
                    let text = [b'X' as u16, 0];
                    if AppendMenuW(state.popup, 0, 1, text.as_ptr()) == FALSE
                        || AppendMenuW(state.popup, 0, 4, text.as_ptr()) == FALSE
                    {
                        return E_FAIL;
                    }
                    if state.default && SetMenuDefaultItem(state.popup, 1, 0) == FALSE {
                        return E_FAIL;
                    }
                    state.query
                }
                4 if args[0] != 0 && IsMenu(state.popup) != FALSE => {
                    state.info = Some((args[0] as *const CommandInfo).read_unaligned());
                    state.invoke
                }
                _ => E_INVALIDARG,
            }
        }
        unsafe {
            let mut slots = [0usize; 11];
            slots[10] = get_ui as *const () as usize;
            let table = com::register_vtable(slots);
            let owner = 0x1234_5678_9000usize as HWND;
            let pidl = [0xccu8, 3, 0, 1, 0, 0];
            let child = pidl.as_ptr().add(1);
            let mut folder = Folder {
                table: table.as_ptr(),
                menu: null_mut(),
                owner,
                child,
            };
            let ptr = (&mut folder as *mut Folder).cast();
            assert_eq!(SHInvokeDefaultCommand(owner, null_mut(), child), E_FAIL);
            assert_eq!(SHInvokeDefaultCommand(owner, ptr, child), E_NOINTERFACE);
            for (id, query, default, invoke, expected, offset) in [
                (0, 4, true, S_OK, S_OK, Some(0usize)),
                (4, 4, false, E_FAIL, E_FAIL, Some(3)),
                (0, 4, false, S_OK, E_FAIL, None),
                (4, E_NOINTERFACE, false, S_OK, E_NOINTERFACE, None),
                (0x8000, 4, true, S_OK, E_INVALIDARG, None),
            ] {
                let mut state = Result {
                    query,
                    default,
                    invoke,
                    popup: 0,
                    info: None,
                };
                let menu = probe(CONTEXT_MENU, context, &mut state as *mut Result as usize);
                folder.menu = menu.cast();
                let ptr = (&mut folder as *mut Folder).cast();
                let hr = if id == 0 {
                    SHInvokeDefaultCommand(owner, ptr, child)
                } else {
                    SHInvokeCommand(owner, ptr, child, id)
                };
                assert_eq!(hr, expected);
                let records = calls(menu);
                assert_eq!(
                    records[0],
                    (3, [state.popup as u64, 0, 1, 0x7fff, u64::from(id == 0)])
                );
                assert_eq!(records.len(), if offset.is_some() { 2 } else { 1 });
                assert_eq!(state.info.as_ref().map(|info| info.verb as usize), offset);
                if let Some(info) = state.info {
                    assert_eq!(
                        (info.size, info.mask, info.owner, info.show),
                        (56, 0x0010_0000, owner, 1)
                    );
                    assert!(
                        info.parameters.is_null()
                            && info.directory.is_null()
                            && info.icon.is_null()
                    );
                    assert_eq!(info.hotkey, 0);
                }
                assert_ne!(state.popup, 0);
                assert_eq!(IsMenu(state.popup), FALSE);
                assert_eq!(ComObj::release(menu), 0);
            }
        }
    }

    #[test]
    fn pidl_streams_interoperate_with_shell32_without_freeing_an_out_only_pointer() {
        use crate::misc::{shcore, shell32};
        unsafe {
            let mut stream = null_mut();
            assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut stream), S_OK);
            // Two opaque SHITEMIDs, one ending at an odd byte, and a terminator.
            let source = [0xab_u8, 3, 0, 0x25, 4, 0, 0x51, 0x52, 0, 0];
            let pidl = source.as_ptr().add(1);
            assert_eq!(IStream_WritePidl(stream, pidl), S_OK);
            assert_eq!(shell32::ILSaveToStream(stream, pidl), S_OK);
            assert_eq!(IStream_WritePidl(stream, [0u8, 0].as_ptr()), S_OK);
            assert_eq!(IStream_WritePidl(stream, null()), S_OK);
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
            let mut bytes = [0xccu8; 11];
            assert_eq!(
                shcore::IStream_Read(stream, bytes.as_mut_ptr().cast(), 11),
                S_OK
            );
            assert_eq!(bytes, [9, 0, 3, 0, 0x25, 4, 0, 0x51, 0x52, 0, 0]);
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
            let mut old = null_mut();
            assert_eq!(shell32::ILLoadFromStream(stream, &mut old), S_OK);
            assert_eq!(old.cast::<[u8; 9]>().read_unaligned(), bytes[2..]);
            let mut buffer = [0xccu8; 10];
            let out = buffer.as_mut_ptr().add(1).cast::<*mut u8>();
            out.write_unaligned(old);
            assert_eq!(IStream_ReadPidl(stream, out), S_OK);
            let value = out.read_unaligned();
            assert_ne!(value, old);
            assert!(crate::heap::is_ours(old.cast()));
            assert_eq!(value.cast::<[u8; 9]>().read_unaligned(), bytes[2..]);
            assert_eq!(old.cast::<[u8; 9]>().read_unaligned(), bytes[2..]);
            shell32::ILFree(old);
            shell32::ILFree(value);
            assert_eq!(IStream_ReadPidl(stream, out), S_OK);
            assert_eq!(out.read_unaligned().cast::<u16>().read_unaligned(), 0);
            shell32::ILFree(out.read_unaligned());
            assert_eq!(IStream_ReadPidl(stream, out), S_OK);
            assert!(out.read_unaligned().is_null());
            assert_eq!(IStream_ReadPidl(stream, out), E_FAIL);
            assert_eq!([buffer[0], buffer[9]], [0xcc; 2]);
            assert_eq!(com::com_call_release(stream), 0);
        }
    }

    #[test]
    fn pidl_wire_size_is_checked_before_any_write_and_includes_the_terminator() {
        use crate::misc::{shcore, shell32};
        unsafe {
            let mut stream = null_mut();
            assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut stream), S_OK);
            let truncated = crate::heap::alloc(3, true).cast::<u8>();
            assert!(!truncated.is_null());
            truncated.cast::<u16>().write_unaligned(3);
            assert_eq!(IStream_WritePidl(stream, truncated), E_INVALIDARG);
            assert!(crate::heap::free(truncated.cast()));
            let size = u16::MAX as usize;
            let mut bytes = vec![0u8; size + 1];
            bytes[..2].copy_from_slice(&(u16::MAX - 1).to_le_bytes());
            assert_eq!(IStream_WritePidl(stream, bytes.as_ptr()), E_INVALIDARG);
            assert_eq!(SHIsEmptyStream(stream), TRUE);
            bytes[..2].copy_from_slice(&(u16::MAX - 2).to_le_bytes());
            bytes[size - 3] = 0xa5;
            assert_eq!(IStream_WritePidl(stream, bytes.as_ptr()), S_OK);
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
            let mut value = null_mut();
            assert_eq!(IStream_ReadPidl(stream, &mut value), S_OK);
            assert!(!value.is_null());
            assert_eq!(std::slice::from_raw_parts(value, size), &bytes[..size]);
            shell32::ILFree(value);
            assert_eq!(com::com_call_release(stream), 0);
        }
    }

    #[test]
    fn pidl_streams_reject_truncated_objects_and_short_write_counts() {
        unsafe fn short(slot: usize, args: Args, at: usize) -> HRESULT {
            if slot != 4 || args[2] == 0 {
                return E_FAIL;
            }
            let count = args[1] as u32;
            (args[2] as *mut u32).write_unaligned(count - u32::from(args[1] as usize == at));
            S_OK
        }
        unsafe {
            let mut out = 1usize as *mut u8;
            assert_eq!(IStream_ReadPidl(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(IStream_ReadPidl(null_mut(), null_mut()), E_POINTER);
            assert_eq!(IStream_WritePidl(null_mut(), null()), E_INVALIDARG);
            for record in [
                &[1u8][..],          // Partial WORD.
                &[1, 0, 0],          // No room for a SHITEMID header.
                &[4, 0, 2, 0],       // Partial payload.
                &[4, 0, 5, 0, 0, 0], // Oversized item.
                &[4, 0, 0, 0, 0, 0], // Bytes after the terminator.
                &[4, 0, 4, 0, 1, 2], // No terminator.
            ] {
                let mut stream = null_mut();
                assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut stream), S_OK);
                assert_eq!(
                    crate::misc::shcore::IStream_Write(
                        stream,
                        record.as_ptr().cast(),
                        record.len() as u32
                    ),
                    S_OK
                );
                assert_eq!(crate::misc::shcore::IStream_Reset(stream), S_OK);
                out = 1usize as *mut u8;
                assert_eq!(IStream_ReadPidl(stream, &mut out), E_FAIL);
                assert!(out.is_null());
                assert_eq!(com::com_call_release(stream), 0);
            }
            for (at, expected_calls) in [(2, 1), (5, 2)] {
                let stream = probe(com::IID_IStream, short, at);
                assert_eq!(
                    IStream_WritePidl(stream.cast(), [1u8, 0].as_ptr()),
                    E_INVALIDARG
                );
                assert_eq!(
                    IStream_WritePidl(stream.cast(), [3u8, 0, 9, 0, 0].as_ptr()),
                    E_FAIL
                );
                assert_eq!(calls(stream).len(), expected_calls);
                assert_eq!(ComObj::release(stream), 0);
            }
        }
    }

    #[test]
    fn empty_stream_fallback_rewinds_only_a_full_successful_probe() {
        unsafe fn stream(slot: usize, a: Args, read: usize) -> HRESULT {
            if slot == 3 && a[1] == 4 && a[2] != 0 {
                (a[2] as *mut u32).write_unaligned(read as u32);
                return S_OK;
            }
            E_FAIL
        }
        unsafe {
            for count in [0, 2, 4] {
                let obj = probe(com::IID_IStream, stream, count);
                assert_eq!(SHIsEmptyStream(obj.cast()), (count != 4) as BOOL);
                let actual = calls(obj);
                assert_eq!((actual[0].0, actual[0].1[1]), (12, 1));
                assert_eq!(actual[1].0, 3);
                if count == 4 {
                    assert_eq!(actual[2], (5, [0; 5]));
                } else {
                    assert_eq!(actual.len(), 2);
                }
                assert_eq!(ComObj::release(obj), 0);
            }
            let mut obj = null_mut();
            assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut obj), S_OK);
            assert_eq!(SHIsEmptyStream(obj), TRUE);
            assert_eq!(invoke(obj, 6, &[1]), S_OK);
            assert_eq!(SHIsEmptyStream(obj), FALSE);
            assert_eq!(com::com_call_release(obj), 0);
        }
    }

    #[test]
    fn change_notifications_enumerate_all_sinks_and_release_temporary_refs() {
        unsafe {
            let iid = PROPERTY_NOTIFY_SINK;
            let core = com::ConnectionPointCore::new(iid);
            let container = com::create_connection_point_container(vec![core.clone()]);
            let sinks = [probe(iid, reject, 0), probe(iid, reject, 0)];
            let mut cookies = [0u32; 2];
            let mut point = null_mut();
            for (i, &sink) in sinks.iter().enumerate() {
                let out = if i == 0 {
                    &mut point as *mut LPVOID
                } else {
                    null_mut()
                };
                assert_eq!(
                    ConnectToConnectionPoint(
                        sink.cast(),
                        &iid,
                        TRUE,
                        container,
                        &mut cookies[i],
                        out
                    ),
                    S_OK
                );
            }
            assert_eq!(IConnectionPoint_OnChanged(point, -7), S_OK);
            assert_eq!(IUnknown_CPContainerOnChanged(container, 57), S_OK);
            for (i, &sink) in sinks.iter().enumerate() {
                assert_eq!(
                    calls(sink),
                    [(3, [0xffff_fff9, 0, 0, 0, 0]), (3, [57, 0, 0, 0, 0])]
                );
                assert_eq!(ComObj::ref_count(sink), 2);
                assert_eq!(
                    ConnectToConnectionPoint(
                        null_mut(),
                        &iid,
                        FALSE,
                        container,
                        &mut cookies[i],
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(ComObj::release(sink), 0);
            }
            assert_eq!(core.sink_count(), 0);
            assert_eq!(com::com_call_release(point), 0);
            assert_eq!(com::com_call_release(container), 0);
        }
    }

    #[test]
    fn restrict_service_forwards_four_opaque_pointers_and_releases_the_service() {
        unsafe fn provider(slot: usize, a: Args, context: usize) -> HRESULT {
            if slot != 3
                || a[0] == 0
                || a[1] == 0
                || (a[0] as *const Guid).read_unaligned() != RESTRICT_SERVICE
                || (a[1] as *const Guid).read_unaligned() != RESTRICT_INTERFACE
            {
                return E_NOINTERFACE;
            }
            com::com_call_qi(context as LPVOID, a[1] as *const Guid, a[2] as *mut LPVOID)
        }
        unsafe fn restrict(slot: usize, a: Args, _: usize) -> HRESULT {
            if slot != 3 || a[3] == 0 {
                return E_FAIL;
            }
            (a[3] as *mut u32).write_unaligned(0xfedc_ba98);
            0x8002_802bu32 as i32
        }
        unsafe {
            let target = probe(RESTRICT_INTERFACE, restrict, 0);
            let service = probe(
                guid("6d5140c1-7436-11ce-8034-00aa006009fa"),
                provider,
                target as usize,
            );
            let mut out = [0u8; 5];
            let result = out.as_mut_ptr().add(1).cast();
            let a = 0x1234_5678_9abcusize as LPVOID;
            let c = 0x2345_6789_abcdusize as LPVOID;
            assert_eq!(
                IUnknown_HandleIRestrict(service.cast(), a, null_mut(), c, null_mut()),
                E_INVALIDARG
            );
            assert!(calls(service).is_empty());
            assert_eq!(
                IUnknown_HandleIRestrict(service.cast(), a, null_mut(), c, result),
                0x8002_802bu32 as i32
            );
            assert_eq!(result.cast::<u32>().read_unaligned(), 0xfedc_ba98);
            assert_eq!(
                calls(target),
                [(3, [a as u64, 0, c as u64, result as u64, 0])]
            );
            assert_eq!(ComObj::release(service), 0);
            assert_eq!(ComObj::release(target), 0);
        }
    }

    #[test]
    fn object_compatibility_collects_named_values_for_explicit_and_persisted_classes() {
        use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
        // Only remove keys created by this test in the in-memory registry.
        struct Keys {
            current: HANDLE,
            created: Vec<Vec<u16>>,
        }
        impl Drop for Keys {
            fn drop(&mut self) {
                unsafe {
                    if !self.current.is_null() {
                        RegCloseKey(self.current);
                    }
                    for name in self.created.iter().rev() {
                        RegDeleteKeyW(MACHINE_HIVE, name.as_ptr());
                    }
                }
            }
        }
        unsafe fn persist(slot: usize, a: Args, context: usize) -> HRESULT {
            if slot != 3 || a[0] == 0 {
                return E_FAIL;
            }
            (a[0] as *mut Guid).write_unaligned((context as *const Guid).read_unaligned());
            S_OK
        }
        unsafe {
            assert_eq!(SHGetObjectCompatFlags(null_mut(), null()), 0);
            let mut raw = [0u8; 17];
            raw[1..].copy_from_slice(&crate::misc::new_guid());
            let id = raw.as_ptr().add(1).cast::<Guid>();
            let text = crate::misc::guid_string(id.cast());
            let mut keys = Keys {
                current: null_mut(),
                created: Vec::new(),
            };
            let mut path = String::new();
            for part in OBJECT_COMPAT_PATH
                .split('\\')
                .chain(std::iter::once(text.as_str()))
            {
                if !path.is_empty() {
                    path.push('\\');
                    RegCloseKey(keys.current);
                    keys.current = null_mut();
                }
                path.push_str(part);
                let wide = crate::strings::to_wide_z(&path);
                let mut disposition = 0;
                assert_eq!(
                    RegCreateKeyExW(
                        MACHINE_HIVE,
                        wide.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        2,
                        null_mut(),
                        &mut keys.current,
                        &mut disposition
                    ),
                    0
                );
                if disposition == 1 {
                    keys.created.push(wide);
                }
                if part == text {
                    assert_eq!(disposition, 1);
                }
            }
            for name in [
                "PINDLL",
                "CTXMENU_LIMITEDQI",
                "NOLEGACYWEBVIEW",
                "NOIPROPERTYSTORE",
                "unbindable",
                "A-VERY-LONG-UNRECOGNIZED-COMPATIBILITY-FLAG",
            ] {
                let name = crate::strings::to_wide_z(name);
                assert_eq!(
                    RegSetValueExW(keys.current, name.as_ptr(), 0, 3, [0u8].as_ptr(), 1),
                    0
                );
            }
            assert_eq!(SHGetObjectCompatFlags(null_mut(), id), 0x2488);
            let obj = probe(com::IID_IPersist, persist, id as usize);
            assert_eq!(SHGetObjectCompatFlags(obj.cast(), null()), 0x2488);
            assert_eq!(ComObj::release(obj), 0);
            drop(keys);
            assert_eq!(SHGetObjectCompatFlags(null_mut(), id), 0);
        }
    }

    #[test]
    fn get_size_shared_reads_hidden_header_for_rw_and_ro_views() {
        unsafe {
            assert_eq!(SHGetSizeShared(null_mut()), 0);
            assert_eq!(SHGetSizeShared(1usize as LPVOID), 0);
            let pid = process::GetCurrentProcessId();
            let payload = b"shared-size-check";
            let h = SHAllocShared(payload.as_ptr().cast(), payload.len() as u32, pid);
            assert!(!h.is_null());
            let rw = SHLockShared(h, pid);
            let ro = SHLockSharedEx(h, pid, FALSE);
            assert!(!rw.is_null() && !ro.is_null());
            assert_eq!(SHGetSizeShared(rw), payload.len() as u32);
            assert_eq!(SHGetSizeShared(ro), payload.len() as u32);
            assert_ne!(SHUnlockShared(ro), FALSE);
            assert_ne!(SHUnlockShared(rw), FALSE);
            assert_ne!(SHFreeShared(h, pid), FALSE);

            let empty = SHAllocShared(null(), 0, pid);
            assert!(!empty.is_null());
            let empty_view = SHLockShared(empty, pid);
            assert!(!empty_view.is_null());
            assert_eq!(SHGetSizeShared(empty_view), 0);
            assert_ne!(SHUnlockShared(empty_view), FALSE);
            assert_ne!(SHFreeShared(empty, pid), FALSE);
        }
    }
}
