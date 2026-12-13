//! OLE menu sharing and accelerator dispatch. Adapted from Wine 12.0-rc2
//! dlls/ole32/ole2.c and include/oleidl.idl, LGPL-2.1-or-later.
//! Copyright 1995 Martin von Loewis, 1999 Francis Beaudet and Noel Borthwick,
//! 1999-2000 Marcus Meissner and Abey George, 2005 Juan Lang,
//! 2011 Adam Martinson for CodeWeavers.

use crate::com::{com_call_slot, register_static_vtable_once, ComPtr};
use crate::kernel32::memory::{
    inaccessible, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::types::*;
use crate::user32::{
    input, keymap,
    message::{PostMessageW, SendMessageW},
    misc::{
        CallNextHookEx, CopyAcceleratorTableW, GetMenuItemCount, GetMenuState, GetSubMenu, IsMenu,
        SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT, HC_ACTION, WH_CALLWNDPROC,
        WH_GETMESSAGE, WH_MSGFILTER,
    },
    window, wm, LPARAM, LRESULT, MSG, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, Once};

const FVIRTKEY: u8 = 1;
const FSHIFT: u8 = 4;
const FCONTROL: u8 = 8;
const FALT: u8 = 16;

pub unsafe extern "win64" fn IsAccelerator(
    table: usize,
    count: i32,
    msg: *const MSG,
    command: *mut u16,
) -> BOOL {
    if table == 0
        || count <= 0
        || msg.is_null()
        || inaccessible(msg as usize, std::mem::size_of::<MSG>(), false).is_some()
    {
        return FALSE;
    }
    let msg = msg.read_unaligned();
    if !matches!(
        msg.message,
        wm::KEYDOWN | wm::SYSKEYDOWN | wm::CHAR | wm::SYSCHAR
    ) {
        return FALSE;
    }
    // Avoid allocating from an unchecked caller count. ACCEL has a six-byte
    // stride in memory even on Win64, with one pad byte after fVirt.
    if count > CopyAcceleratorTableW(table, null_mut(), 0) {
        return FALSE;
    }
    let mut entries = Vec::<[u8; 6]>::new();
    if entries.try_reserve_exact(count as usize).is_err() {
        return FALSE;
    }
    entries.resize(count as usize, [0; 6]);
    if CopyAcceleratorTableW(table, entries.as_mut_ptr().cast(), count) != count {
        return FALSE;
    }
    for [flags, _, key_low, key_high, cmd_low, cmd_high] in entries {
        if u16::from_le_bytes([key_low, key_high]) as usize != msg.wparam {
            continue;
        }
        let matches = if msg.message == wm::CHAR {
            flags & (FVIRTKEY | FALT) == 0
        } else if flags & FVIRTKEY != 0 {
            let mut modifiers = 0;
            for (key, mask) in [
                (keymap::VK_SHIFT, FSHIFT),
                (keymap::VK_CONTROL, FCONTROL),
                (keymap::VK_MENU, FALT),
            ] {
                if input::GetKeyState(key as i32) < 0 {
                    modifiers |= mask;
                }
            }
            flags & (FSHIFT | FCONTROL | FALT) == modifiers
        } else {
            flags & FALT != 0 && msg.lparam & 0x2100_0000 == 0x2000_0000
        };
        if matches {
            if !command.is_null() {
                if !super::advisory::writable(command) {
                    return FALSE;
                }
                command.write_unaligned(u16::from_le_bytes([cmd_low, cmd_high]));
            }
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn OleTranslateAccelerator(
    frame: *mut c_void,
    info: *const u8,
    msg: *mut MSG,
) -> HRESULT {
    if info.is_null() || inaccessible(info as usize, 28, false).is_some() {
        return E_INVALIDARG;
    }
    // OLEINPLACEFRAMEINFO on Win64 has hwndFrame at 8, HACCEL at 16.
    let table = info.add(16).cast::<usize>().read_unaligned();
    let count = info.add(24).cast::<i32>().read_unaligned();
    let mut command = 0;
    if IsAccelerator(table, count, msg, &mut command) == FALSE {
        return S_FALSE;
    }
    // IOleInPlaceFrame::TranslateAccelerator follows EnableModeless.
    if let Err(hr) = crate::misc::combase::interface::method(frame, 14) {
        return hr;
    }
    com_call_slot(frame, 14, msg as u64, command as u64, 0)
}

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const WM_DRAWITEM: u32 = 0x002b;
const WM_INITMENU: u32 = 0x0116;
const WM_INITMENUPOPUP: u32 = 0x0117;
const WM_MENUSELECT: u32 = 0x011f;
const MF_POPUP: u16 = 0x10;
const MF_SYSMENU: u16 = 0x2000;
const ODT_MENU: u32 = 1;
// Grayed, disabled, popup, separator, or system-menu entry.
const MF_NO_COMMAND: u16 = 1 | 2 | MF_POPUP | 0x0800 | MF_SYSMENU;
static PROPERTY: LazyLock<Vec<u16>> =
    LazyLock::new(|| crate::strings::to_wide_z("PROP_OLEMenuDescriptor"));

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Descriptor {
    frame: usize,
    active: usize,
    widths: [i32; 6],
    menu: usize,
    server: BOOL,
}
const _: () = assert!(std::mem::size_of::<Descriptor>() == 56);

// A HOLEMENU is movable memory. Keep our own handle inventory so invalid
// descriptors can never free or overwrite unrelated HGLOBAL allocations.
static DESCRIPTORS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(Default::default);

unsafe fn descriptor(handle: HANDLE) -> Option<Descriptor> {
    if GlobalSize(handle) != std::mem::size_of::<Descriptor>() {
        return None;
    }
    let ptr = GlobalLock(handle).cast::<Descriptor>();
    if ptr.is_null() {
        return None;
    }
    let value = ptr.read_unaligned();
    GlobalUnlock(handle);
    Some(value)
}

unsafe fn store_descriptor(handle: HANDLE, value: Descriptor) -> bool {
    let ptr = GlobalLock(handle).cast::<Descriptor>();
    if ptr.is_null() {
        return false;
    }
    ptr.write_unaligned(value);
    GlobalUnlock(handle);
    true
}

pub unsafe extern "win64" fn OleCreateMenuDescriptor(menu: usize, widths: *const i32) -> HANDLE {
    if menu == 0
        || widths.is_null()
        || inaccessible(widths as usize, std::mem::size_of::<[i32; 6]>(), false).is_some()
    {
        return null_mut();
    }
    let widths = widths.cast::<[i32; 6]>().read_unaligned();
    if widths.iter().any(|&width| width < 0) {
        return null_mut();
    }
    let handle = GlobalAlloc(0x42, std::mem::size_of::<Descriptor>());
    if handle.is_null() {
        return null_mut();
    }
    if !store_descriptor(
        handle,
        Descriptor {
            widths,
            menu,
            ..Descriptor::default()
        },
    ) {
        GlobalFree(handle);
        return null_mut();
    }
    DESCRIPTORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle as usize);
    handle
}

pub unsafe extern "win64" fn OleDestroyMenuDescriptor(handle: HANDLE) -> HRESULT {
    if handle.is_null() {
        return S_OK;
    }
    let mut descriptors = DESCRIPTORS.lock().unwrap_or_else(|e| e.into_inner());
    if !descriptors.contains(&(handle as usize)) {
        return E_INVALIDARG;
    }
    let Some(desc) = descriptor(handle) else {
        return E_UNEXPECTED;
    };
    if desc.frame != 0 || !GlobalFree(handle).is_null() {
        return E_FAIL;
    }
    descriptors.remove(&(handle as usize));
    S_OK
}

#[derive(Clone, Copy)]
struct Hooks {
    frame: usize,
    active: usize,
    descriptor: usize,
    call: usize,
    get: usize,
    filter: usize,
}

thread_local! {
    static INSTALLED: Cell<Option<Hooks>> = const { Cell::new(None) };
    static HELP: RefCell<Option<Rc<Help>>> = const { RefCell::new(None) };
}

// OleSetMenuDescriptor requests the F1 filter only when both in-place
// interfaces are supplied. IOleWindow::ContextSensitiveHelp is slot 4
// on both. Keep references in the installing apartment and hold no TLS
// borrow while invoking either participant.
struct Help {
    frame: ComPtr,
    active: ComPtr,
    selected: Cell<Option<(usize, u16)>>,
    entering: Cell<bool>,
}

impl Help {
    unsafe fn new(frame: *mut c_void, active: *mut c_void) -> Result<Option<Rc<Self>>, HRESULT> {
        if frame.is_null() || active.is_null() {
            return Ok(None);
        }
        for ptr in [frame, active] {
            if [1, 2, 4]
                .into_iter()
                .any(|slot| super::advisory::method(ptr, slot).is_none())
            {
                return Err(E_INVALIDARG);
            }
        }
        Ok(Some(Rc::new(Self {
            frame: ComPtr::retain(frame).ok_or(E_INVALIDARG)?,
            active: ComPtr::retain(active).ok_or(E_INVALIDARG)?,
            selected: Cell::new(None),
            entering: Cell::new(false),
        })))
    }

    unsafe fn enter(&self, hooks: Hooks, server: bool) -> bool {
        let Some((menu, command)) = self.selected.get() else {
            return false;
        };
        let flags = GetMenuState(menu, command as u32, 0);
        if flags == u32::MAX || flags & (MF_NO_COMMAND as u32) != 0 || self.entering.replace(true) {
            return false;
        }
        let current = || {
            HELP.with(|slot| {
                slot.borrow()
                    .as_deref()
                    .is_some_and(|help| std::ptr::eq(help, self))
            }) && self.selected.get() == Some((menu, command))
                && installed(hooks.frame)
                    .is_some_and(|(next, _)| next.descriptor == hooks.descriptor)
        };
        let frame = self.frame.as_ptr();
        let active = self.active.as_ptr();
        let entered_frame = com_call_slot(frame, 4, 1, 0, 0) == S_OK;
        let entered_active =
            entered_frame && current() && com_call_slot(active, 4, 1, 0, 0) == S_OK;
        let destination = if server { hooks.active } else { hooks.frame };
        let posted = entered_active
            && current()
            && PostMessageW(destination as HWND, wm::COMMAND, command as WPARAM, 0) != FALSE;
        if posted {
            // The recipient leaves help mode when it handles WM_COMMAND.
            self.selected.set(None);
        } else {
            // A rejected transition or a reentrant uninstall must not leave
            // the other party in help mode without a pending command.
            if entered_active {
                com_call_slot(active, 4, 0, 0, 0);
            }
            if entered_frame {
                com_call_slot(frame, 4, 0, 0, 0);
            }
        }
        self.entering.set(false);
        posted
    }
}

unsafe extern "win64" fn help_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const MSGF_MENU: i32 = 2;
    const VK_F1: usize = 0x70;
    if code == MSGF_MENU && lp != 0 {
        let msg = (lp as *const MSG).read_unaligned();
        if msg.message == wm::KEYDOWN && msg.wparam == VK_F1 {
            let active = INSTALLED.get().and_then(|h| installed(h.frame));
            let help = HELP.with(|slot| slot.borrow().clone());
            if let (Some((hooks, desc)), Some(help)) = (active, help) {
                if help.enter(hooks, desc.server != FALSE) {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(0, code, wp, lp)
}

unsafe fn detach(hooks: Hooks) -> HRESULT {
    INSTALLED.set(None);
    let _help = HELP.with(|slot| slot.take());
    let filter = hooks.filter == 0 || UnhookWindowsHookEx(hooks.filter) != FALSE;
    let get = UnhookWindowsHookEx(hooks.get);
    let call = UnhookWindowsHookEx(hooks.call);
    let frame = hooks.frame as HWND;
    if window::GetPropW(frame, PROPERTY.as_ptr()) == hooks.descriptor {
        window::RemovePropW(frame, PROPERTY.as_ptr());
    }
    let descriptors = DESCRIPTORS.lock().unwrap_or_else(|e| e.into_inner());
    if descriptors.contains(&hooks.descriptor) {
        let handle = hooks.descriptor as HANDLE;
        if let Some(mut desc) = descriptor(handle) {
            desc.frame = 0;
            desc.active = 0;
            desc.server = FALSE;
            store_descriptor(handle, desc);
        }
    }
    if get == FALSE || call == FALSE || !filter {
        E_FAIL
    } else {
        S_OK
    }
}

pub(super) unsafe fn uninitialize() {
    if let Some(hooks) = INSTALLED.get() {
        detach(hooks);
    }
}

/// Return the root menu index containing a popup. Follow nested popups
/// iteratively so a malformed circular or very deep menu cannot recurse.
unsafe fn server_popup(desc: &Descriptor, popup: usize) -> bool {
    if popup == 0 || popup == desc.menu {
        return false;
    }
    let mut visited = HashSet::from([desc.menu]);
    for index in 0..GetMenuItemCount(desc.menu) {
        let mut stack = vec![GetSubMenu(desc.menu, index)];
        while let Some(menu) = stack.pop() {
            if menu == 0 || !visited.insert(menu) {
                continue;
            }
            if menu == popup {
                let mut end = 0i64;
                for (group, width) in desc.widths.iter().enumerate() {
                    end += i64::from(*width);
                    if i64::from(index) < end {
                        // File, Edit, Container, Object, Window, Help.
                        return group % 2 == 1;
                    }
                }
                return false;
            }
            for child in 0..GetMenuItemCount(menu) {
                stack.push(GetSubMenu(menu, child));
            }
        }
    }
    false
}

unsafe fn installed(frame: usize) -> Option<(Hooks, Descriptor)> {
    let hooks = INSTALLED.get()?;
    if hooks.frame != frame
        || window::GetPropW(frame as HWND, PROPERTY.as_ptr()) != hooks.descriptor
    {
        return None;
    }
    let desc = descriptor(hooks.descriptor as HANDLE)?;
    if desc.active != hooks.active || desc.frame != frame {
        return None;
    }
    Some((hooks, desc))
}

unsafe fn route_call(msg: CWPSTRUCT) {
    if msg.message == wm::NCDESTROY {
        if let Some(hooks) = INSTALLED
            .get()
            .filter(|h| h.frame == msg.hwnd || h.active == msg.hwnd)
        {
            detach(hooks);
        }
        return;
    }
    if !matches!(
        msg.message,
        WM_INITMENU | WM_INITMENUPOPUP | WM_MENUSELECT | WM_DRAWITEM
    ) {
        return;
    }
    let Some((hooks, mut desc)) = installed(msg.hwnd) else {
        return;
    };
    if msg.message != WM_DRAWITEM {
        HELP.with(|slot| {
            if let Some(help) = slot.borrow().as_ref() {
                let flags = (msg.wparam >> 16) as u16;
                let selected =
                    msg.message == WM_MENUSELECT && msg.lparam != 0 && flags & MF_NO_COMMAND == 0;
                help.selected
                    .set(selected.then_some((msg.lparam as usize, msg.wparam as u16)));
            }
        });
    }
    match msg.message {
        WM_INITMENU => desc.server = FALSE,
        WM_INITMENUPOPUP => desc.server = server_popup(&desc, msg.wparam) as BOOL,
        WM_MENUSELECT => {
            let flags = (msg.wparam >> 16) as u16;
            if flags & MF_SYSMENU != 0 {
                return;
            }
            if flags & MF_POPUP != 0 {
                let parent = msg.lparam as usize;
                let selected = GetSubMenu(parent, (msg.wparam as u16) as i32);
                desc.server =
                    server_popup(&desc, if selected != 0 { selected } else { parent }) as BOOL;
            } else if msg.lparam != 0 {
                desc.server = server_popup(&desc, msg.lparam as usize) as BOOL;
            }
        }
        WM_DRAWITEM => {
            if msg.wparam != 0
                || msg.lparam == 0
                || inaccessible(msg.lparam as usize, 4, false).is_some()
                || (msg.lparam as *const u32).read_unaligned() != ODT_MENU
            {
                return;
            }
        }
        _ => return,
    }
    if !store_descriptor(hooks.descriptor as HANDLE, desc) {
        return;
    }
    // SendMessage may synchronously uninstall the hooks or destroy the menu.
    // No table or movable memory remains locked across the callback.
    if msg.message == WM_INITMENU || desc.server != FALSE {
        SendMessageW(hooks.active as HWND, msg.message, msg.wparam, msg.lparam);
    }
}

unsafe extern "win64" fn call_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION && lp != 0 {
        route_call((lp as *const CWPSTRUCT).read_unaligned());
    }
    CallNextHookEx(0, code, wp, lp)
}

unsafe extern "win64" fn get_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION && lp != 0 {
        let ptr = lp as *mut MSG;
        let msg = ptr.read_unaligned();
        if msg.message == wm::COMMAND && (msg.wparam >> 16) as u16 == 0 && msg.lparam == 0 {
            if let Some((hooks, desc)) = installed(msg.hwnd) {
                if desc.server != FALSE {
                    std::ptr::addr_of_mut!((*ptr).hwnd).write_unaligned(hooks.active);
                }
            }
        }
    }
    CallNextHookEx(0, code, wp, lp)
}

pub unsafe extern "win64" fn OleSetMenuDescriptor(
    handle: HANDLE,
    frame: HWND,
    active: HWND,
    frame_interface: *mut c_void,
    object_interface: *mut c_void,
) -> HRESULT {
    if frame.is_null() || (!handle.is_null() && (active.is_null() || frame == active)) {
        return E_INVALIDARG;
    }
    if handle.is_null() {
        return match INSTALLED.get() {
            Some(hooks) if hooks.frame == frame as usize => detach(hooks),
            Some(_) => E_FAIL,
            None => S_OK,
        };
    }
    if INSTALLED.get().is_some() {
        return E_FAIL;
    }
    let help = match Help::new(frame_interface, object_interface) {
        Ok(help) => help,
        Err(hr) => return hr,
    };
    // AddRef above may have installed a different descriptor.
    if INSTALLED.get().is_some() {
        return E_FAIL;
    }
    let tid = crate::teb::thread_id();
    if !window::get(frame as usize).is_some_and(|w| w.tid == tid)
        || !window::exists(active as usize)
    {
        return E_INVALIDARG;
    }
    let descriptors = DESCRIPTORS.lock().unwrap_or_else(|e| e.into_inner());
    if !descriptors.contains(&(handle as usize)) {
        return E_UNEXPECTED;
    }
    let Some(mut desc) = descriptor(handle) else {
        return E_UNEXPECTED;
    };
    if desc.frame != 0 || IsMenu(desc.menu) == FALSE {
        return E_FAIL;
    }
    static REGISTER: Once = Once::new();
    let get_proc = get_hook as *const () as usize;
    let call_proc = call_hook as *const () as usize;
    let filter_proc = help_hook as *const () as usize;
    register_static_vtable_once(&REGISTER, &[get_proc, call_proc, filter_proc]);
    let get = SetWindowsHookExW(WH_GETMESSAGE, get_proc, null_mut(), tid);
    if get == 0 {
        return E_FAIL;
    }
    let call = SetWindowsHookExW(WH_CALLWNDPROC, call_proc, null_mut(), tid);
    if call == 0 {
        UnhookWindowsHookEx(get);
        return E_FAIL;
    }
    let filter = if help.is_some() {
        let filter = SetWindowsHookExW(WH_MSGFILTER, filter_proc, null_mut(), tid);
        if filter == 0 {
            UnhookWindowsHookEx(call);
            UnhookWindowsHookEx(get);
            return E_FAIL;
        }
        filter
    } else {
        0
    };
    desc.frame = frame as usize;
    desc.active = active as usize;
    desc.server = FALSE;
    if !store_descriptor(handle, desc)
        || window::SetPropW(frame, PROPERTY.as_ptr(), handle as usize) == FALSE
    {
        desc.frame = 0;
        desc.active = 0;
        store_descriptor(handle, desc);
        if filter != 0 {
            UnhookWindowsHookEx(filter);
        }
        UnhookWindowsHookEx(call);
        UnhookWindowsHookEx(get);
        return E_FAIL;
    }
    drop(descriptors);
    let previous = HELP.with(|slot| slot.replace(help));
    INSTALLED.set(Some(Hooks {
        frame: frame as usize,
        active: active as usize,
        descriptor: handle as usize,
        call,
        get,
        filter,
    }));
    drop(previous);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{
        message::PeekMessageW,
        misc::{
            AppendMenuW, CreateAcceleratorTableW, CreateMenu, CreatePopupMenu,
            DestroyAcceleratorTable, DestroyMenu,
        },
        register_typed_host_wndproc, TEST_SERIAL,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    type Match = unsafe extern "win64" fn(usize, i32, *const MSG, *mut u16) -> BOOL;
    type Translate = unsafe extern "win64" fn(*mut c_void, *const u8, *mut MSG) -> HRESULT;
    type Create = unsafe extern "win64" fn(usize, *const i32) -> HANDLE;
    type Install =
        unsafe extern "win64" fn(HANDLE, HWND, HWND, *mut c_void, *mut c_void) -> HRESULT;
    type Destroy = unsafe extern "win64" fn(HANDLE) -> HRESULT;

    macro_rules! registered {
        ($name:ident, $ty:ty) => {{
            let declared: $ty = $name;
            let ptr = crate::lookup("ole32.dll", stringify!($name)).unwrap();
            assert_eq!(declared as *const (), ptr);
            std::mem::transmute::<*const (), $ty>(ptr)
        }};
    }

    #[test]
    fn menu_filter_enters_both_help_contexts_routes_f1_and_unwinds_on_reentrancy() {
        use crate::com::{
            com_add_ref, com_call_release, com_release, register_vtable_once, ComObj,
        };
        use crate::user32::misc::CallMsgFilterW;
        use std::sync::OnceLock;

        #[derive(Default)]
        struct Window {
            calls: RefCell<Vec<BOOL>>,
            reject: Cell<bool>,
            remove: Cell<usize>,
        }
        unsafe extern "win64" fn context(this: *mut ComObj<Window>, enter: BOOL) -> HRESULT {
            let window = &(*this).inner;
            window.calls.borrow_mut().push(enter);
            if enter != FALSE {
                let frame = window.remove.take();
                if frame != 0 {
                    return OleSetMenuDescriptor(
                        null_mut(),
                        frame as HWND,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    );
                }
                if window.reject.get() {
                    return E_FAIL;
                }
            }
            S_OK
        }
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let frame = window::create_virtual_dialog_hwnd(
                "OleHelpFrame",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let active = window::create_virtual_dialog_hwnd(
                "OleHelpObject",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let menu = CreateMenu();
            let popup = CreatePopupMenu();
            let label = crate::strings::to_wide_z("Action");
            assert_eq!(
                AppendMenuW(menu, MF_POPUP as u32, popup, label.as_ptr()),
                TRUE
            );
            assert_eq!(AppendMenuW(popup, 0, 351, label.as_ptr()), TRUE);
            let desc = OleCreateMenuDescriptor(menu, [0, 1, 0, 0, 0, 0].as_ptr());
            assert!(!desc.is_null());
            static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    0,
                    com_add_ref::<Window> as *const () as usize,
                    com_release::<Window> as *const () as usize,
                    0,
                    context as *const () as usize,
                ]
            });
            let container = ComObj::new(table, Window::default());
            let server = ComObj::new(table, Window::default());
            let install = registered!(OleSetMenuDescriptor, Install);
            let null = null_mut();
            assert_eq!(install(desc, frame, active, container.cast(), null), S_OK);
            assert_eq!(ComObj::ref_count(container), 1);
            let mut key = MSG {
                hwnd: frame as usize,
                message: wm::KEYDOWN,
                wparam: 0x70,
                ..Default::default()
            };
            SendMessageW(frame, WM_MENUSELECT, 351, popup as isize);
            assert_eq!(CallMsgFilterW(&mut key, 2), FALSE);
            assert_eq!(install(null, frame, null, null, null), S_OK);

            assert_eq!(
                install(desc, frame, active, container.cast(), server.cast()),
                S_OK
            );
            assert_eq!(
                (ComObj::ref_count(container), ComObj::ref_count(server)),
                (2, 2)
            );
            SendMessageW(frame, WM_INITMENUPOPUP, popup, 0);
            assert_eq!(CallMsgFilterW(&mut key, 2), FALSE);
            SendMessageW(frame, WM_MENUSELECT, 351, popup as isize);
            assert_eq!(CallMsgFilterW(&mut key, 3), FALSE);
            (*server).inner.reject.set(true);
            assert_eq!(CallMsgFilterW(&mut key, 2), FALSE);
            assert_eq!((*container).inner.calls.take(), [TRUE, FALSE]);
            assert_eq!((*server).inner.calls.take(), [TRUE]);
            (*server).inner.reject.set(false);
            assert_eq!(CallMsgFilterW(&mut key, 2), TRUE);
            assert_eq!((*container).inner.calls.take(), [TRUE]);
            assert_eq!((*server).inner.calls.take(), [TRUE]);
            let mut posted = MSG::default();
            assert_eq!(
                PeekMessageW(&mut posted, active, wm::COMMAND, wm::COMMAND, 1),
                TRUE
            );
            assert_eq!(
                (posted.hwnd, posted.wparam, posted.lparam),
                (active as usize, 351, 0)
            );

            SendMessageW(frame, WM_MENUSELECT, 351, popup as isize);
            (*container).inner.remove.set(frame as usize);
            assert_eq!(CallMsgFilterW(&mut key, 2), FALSE);
            assert_eq!((*container).inner.calls.take(), [TRUE, FALSE]);
            assert!((*server).inner.calls.take().is_empty());
            assert_eq!(window::GetPropW(frame, PROPERTY.as_ptr()), 0);
            assert_eq!(com_call_release(container.cast()), 0);
            assert_eq!(com_call_release(server.cast()), 0);
            assert_eq!(OleDestroyMenuDescriptor(desc), S_OK);
            assert_eq!(DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(active), TRUE);
            assert_eq!(window::DestroyWindow(frame), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn menu_accelerator_matches_character_alt_and_exact_virtual_modifiers() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let check = registered!(IsAccelerator, Match);
            let entries = [
                0,
                0,
                b'a',
                0,
                0x34,
                0x12,
                FALT,
                0,
                b'x',
                0,
                0x78,
                0x56,
                FVIRTKEY | FCONTROL,
                0,
                b'D',
                0,
                55,
                0,
            ];
            let table = CreateAcceleratorTableW(entries.as_ptr(), 3);
            assert_ne!(table, 0);
            let mut bytes = [0u8; 50];
            let msg = bytes.as_mut_ptr().add(1).cast::<MSG>();
            let mut command = [0xa5u8; 4];
            let out = command.as_mut_ptr().add(1).cast::<u16>();
            let mut event = MSG {
                message: wm::CHAR,
                wparam: b'a' as usize,
                ..MSG::default()
            };
            msg.write_unaligned(event);
            assert_eq!(check(table, 4, msg, out), FALSE);
            assert_eq!(check(table, 1, std::ptr::dangling(), out), FALSE);
            assert_eq!(check(table, 1, msg, std::ptr::dangling_mut()), FALSE);
            assert!(OleCreateMenuDescriptor(1, std::ptr::dangling()).is_null());
            assert_eq!(command, [0xa5; 4]);
            assert_eq!(check(table, 1, msg, out), TRUE);
            assert_eq!(command, [0xa5, 0x34, 0x12, 0xa5]);
            event.message = wm::SYSCHAR;
            event.wparam = b'x' as usize;
            event.lparam = 0x2100_0000;
            msg.write_unaligned(event);
            assert_eq!(check(table, 3, msg, out), FALSE);
            event.lparam = 0x2000_0000;
            msg.write_unaligned(event);
            assert_eq!(check(table, 3, msg, out), TRUE);
            assert_eq!(out.read_unaligned(), 0x5678);
            event.message = wm::KEYDOWN;
            event.wparam = b'D' as usize;
            event.lparam = 0;
            msg.write_unaligned(event);
            let mut previous = [0u8; 256];
            input::GetKeyboardState(previous.as_mut_ptr());
            let mut keys = [0u8; 256];
            keys[keymap::VK_CONTROL as usize] = 0x80;
            input::SetKeyboardState(keys.as_ptr());
            let matched = check(table, 3, msg, out);
            keys[keymap::VK_SHIFT as usize] = 0x80;
            input::SetKeyboardState(keys.as_ptr());
            let shifted = check(table, 3, msg, null_mut());
            input::SetKeyboardState(previous.as_ptr());
            assert_eq!((matched, shifted, out.read_unaligned()), (TRUE, FALSE, 55));
            assert_eq!(DestroyAcceleratorTable(table), TRUE);
            assert_eq!(check(table, 3, msg, out), FALSE);
        }
    }

    #[test]
    fn menu_translate_dispatches_frame_slot_with_original_message_and_command() {
        #[repr(C)]
        struct Frame {
            table: *const usize,
            message: *mut MSG,
            command: u16,
        }
        unsafe extern "win64" fn translate(
            this: *mut Frame,
            msg: *mut MSG,
            command: u16,
        ) -> HRESULT {
            (*this).message = msg;
            (*this).command = command;
            E_FAIL
        }
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let invoke = registered!(OleTranslateAccelerator, Translate);
            let table = CreateAcceleratorTableW([0, 0, b'y', 0, 2, 1].as_ptr(), 1);
            let mut vtable = [0usize; 15];
            vtable[14] = translate as *const () as usize;
            crate::com::register_vtable_ptrs(&vtable);
            let mut frame = Frame {
                table: vtable.as_ptr(),
                message: null_mut(),
                command: 0,
            };
            let mut info = [0u8; 33];
            let p = info.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(32);
            p.add(16).cast::<usize>().write_unaligned(table);
            p.add(24).cast::<u32>().write_unaligned(1);
            let mut msg = MSG {
                message: wm::CHAR,
                wparam: b'b' as usize,
                ..MSG::default()
            };
            let ptr = (&mut frame as *mut Frame).cast();
            assert_eq!(invoke(ptr, std::ptr::dangling(), &mut msg), E_INVALIDARG);
            assert_eq!(invoke(ptr, p, &mut msg), S_FALSE);
            assert!(frame.message.is_null());
            msg.wparam = b'y' as usize;
            assert_eq!(invoke(std::ptr::dangling_mut(), p, &mut msg), E_POINTER);
            assert_eq!(invoke(ptr, p, &mut msg), E_FAIL);
            assert_eq!(frame.message, &mut msg as *mut MSG);
            assert_eq!(frame.command, 0x102);
            assert_eq!(DestroyAcceleratorTable(table), TRUE);
        }
    }

    #[test]
    fn menu_descriptor_routes_only_server_groups_and_unhooks() {
        static SENT: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn proc(_: HWND, msg: u32, _: WPARAM, _: LPARAM) -> LRESULT {
            if matches!(
                msg,
                WM_INITMENU | WM_INITMENUPOPUP | WM_MENUSELECT | WM_DRAWITEM
            ) {
                SENT.fetch_add(1, Ordering::Relaxed);
            }
            0
        }
        unsafe fn command(frame: HWND, wp: usize, lp: isize) -> usize {
            let mut msg = MSG::default();
            assert_eq!(PostMessageW(frame, wm::COMMAND, wp, lp), TRUE);
            assert_eq!(
                PeekMessageW(&mut msg, frame, wm::COMMAND, wm::COMMAND, 1),
                TRUE
            );
            msg.hwnd
        }
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let create = registered!(OleCreateMenuDescriptor, Create);
            let install = registered!(OleSetMenuDescriptor, Install);
            let destroy = registered!(OleDestroyMenuDescriptor, Destroy);
            SENT.store(0, Ordering::Relaxed);
            let frame = window::create_virtual_dialog_hwnd(
                "OleMenuFrameTest",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let active = window::create_virtual_dialog_hwnd(
                "OleMenuActiveTest",
                "",
                0,
                register_typed_host_wndproc(proc),
            ) as HWND;
            let menu = CreateMenu();
            let file = CreatePopupMenu();
            let edit = CreatePopupMenu();
            let popup = CreatePopupMenu();
            let label = crate::strings::to_wide_z("Item");
            for (parent, child) in [(menu, file), (menu, edit), (edit, popup)] {
                assert_eq!(
                    AppendMenuW(parent, MF_POPUP as u32, child, label.as_ptr()),
                    TRUE
                );
            }
            let mut bytes = [0u8; 25];
            let widths = bytes.as_mut_ptr().add(1).cast::<i32>();
            widths
                .cast::<[i32; 6]>()
                .write_unaligned([1, 1, 0, 0, 0, 0]);
            assert!(create(0, widths).is_null());
            let desc = create(menu, widths);
            assert!(!desc.is_null());
            let null = null_mut();
            assert_eq!(install(desc, frame, null, null, null), E_INVALIDARG);
            assert_eq!(install(desc, frame, active, null, null), S_OK);
            assert_eq!(window::GetPropW(frame, PROPERTY.as_ptr()), desc as usize);
            assert_eq!(install(desc, frame, active, null, null), E_FAIL);
            assert_eq!(destroy(desc), E_FAIL);
            SendMessageW(frame, WM_INITMENU, menu, 0);
            SendMessageW(frame, WM_INITMENUPOPUP, file, 0);
            assert_eq!(SENT.load(Ordering::Relaxed), 1);
            assert_eq!(command(frame, 5, 0), frame as usize);
            SendMessageW(frame, WM_INITMENUPOPUP, popup, 0);
            assert_eq!(SENT.load(Ordering::Relaxed), 2);
            assert_eq!(command(frame, 6, 0), active as usize);
            assert_eq!(command(frame, 0x10006, 0), frame as usize);
            assert_eq!(command(frame, 6, 1), frame as usize);
            assert_eq!(install(null, frame, null, null, null), S_OK);
            assert_eq!(window::GetPropW(frame, PROPERTY.as_ptr()), 0);
            assert_eq!(command(frame, 6, 0), frame as usize);
            assert_eq!(destroy(desc), S_OK);
            assert_eq!(destroy(desc), E_INVALIDARG);
            assert_eq!(DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(active), TRUE);
            assert_eq!(window::DestroyWindow(frame), TRUE);
        })
        .join()
        .unwrap();
    }
}
