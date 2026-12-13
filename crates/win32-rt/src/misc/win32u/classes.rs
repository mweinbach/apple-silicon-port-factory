//! Counted class-name syscalls from Wine 12.0-rc2 dlls/win32u/class.c,
//! dlls/user32/class.c, server/class.c and include/ntuser.h.
//! Copyright 1993, 1996, 2003 Alexandre Julliard, 1995 Martin von Loewis,
//! 1998 Juergen Schmied, 2002 Mike McCormack.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::user32::{class::WNDCLASSEX, e, ATOM};
use std::sync::atomic::Ordering;

unsafe fn checked<T>(p: *const T, count: usize, write: bool) -> bool {
    gdi32::guest_buffer(p, count, write)
        && crate::heap::size(p.cast_mut().cast())
            .is_none_or(|n| n >= count * std::mem::size_of::<T>())
}

/// Names are always counted UTF-16, even when the registered procedure is
/// ANSI. The class table owns its own copy, while a query returns the original
/// caller's class-name pointer, not the address of this temporary string.
unsafe fn name_parts(us: *const UnicodeString) -> Option<(String, usize)> {
    if !checked(us, 1, false) {
        return None;
    }
    let length = std::ptr::addr_of!((*us).length).read_unaligned();
    let cap = std::ptr::addr_of!((*us).maximum_length).read_unaligned();
    let buffer = std::ptr::addr_of!((*us).buffer).read_unaligned();
    if !(2..=510).contains(&length) || length % 2 != 0 || length > cap {
        return None;
    }
    let count = length as usize / 2;
    if !checked(buffer, count, false) {
        return None;
    }
    let units = crate::strings::read_wide_slice(buffer, count);
    if units.contains(&0) {
        return None;
    }
    Some((String::from_utf16(&units).ok()?, buffer as usize))
}

fn user_module() -> Option<usize> {
    crate::try_loader().and_then(|l| l.get_module_handle(Some("user32.dll")))
}

fn lookup(name: String, instance: usize) -> Option<std::sync::Arc<class::Class>> {
    let c = class::find(&class::ClassName::Name(name))?;
    let registered = c.instance.load(Ordering::Relaxed);
    if instance != 0
        && !c.system
        && c.style.load(Ordering::Relaxed) & class::CS_GLOBALCLASS == 0
        && registered != instance
        && (registered >> 16 == 0 || registered >> 16 != instance >> 16)
    {
        return None;
    }
    Some(c)
}

pub unsafe extern "win64" fn NtUserRegisterClassExWOW(
    wc: *const WNDCLASSEX,
    name: *const UnicodeString,
    version: *const UnicodeString,
    menu: *mut c_void,
    fnid: u32,
    flags: u32,
    wow: *mut u32,
) -> ATOM {
    if !checked(wc, 1, false) || (!version.is_null() && !checked(version, 1, false)) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let wc = wc.read_unaligned();
    if wc.cb_size as usize != std::mem::size_of::<WNDCLASSEX>()
        || (wc.instance != 0 && user_module() == Some(wc.instance))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some((name, _)) = name_parts(name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    // The process-local class table can retain an integer menu resource,
    // not a client-owned A/W menu-string pair or a versioned class alias.
    if flags > 1
        || fnid != 0
        || !wow.is_null()
        || menu as usize > u16::MAX as usize
        || (!version.is_null() && std::ptr::addr_of!((*version).length).read_unaligned() != 0)
    {
        log::warn!("NtUserRegisterClassExWOW: unsupported version, menu or WOW registration (flags {flags:#x}, fnid {fnid})");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let instance = if wc.instance == 0 {
        crate::try_loader()
            .and_then(|l| l.get_module_handle(None))
            .unwrap_or(0)
    } else {
        wc.instance
    };
    class::register(class::ClassDesc {
        name,
        style: wc.style,
        wndproc: wc.wndproc,
        cls_extra: wc.cls_extra,
        wnd_extra: wc.wnd_extra,
        instance,
        icon: wc.icon,
        icon_sm: wc.icon_sm,
        cursor: wc.cursor,
        background: wc.background,
        menu_name: menu as usize,
        unicode: flags == 0,
    })
}

pub unsafe extern "win64" fn NtUserGetClassInfoEx(
    instance: HINSTANCE,
    name: *const UnicodeString,
    wc: *mut WNDCLASSEX,
    menu: *mut *mut c_void,
    ansi: BOOL,
) -> ATOM {
    let Some((name, pointer)) = name_parts(name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(c) = lookup(name, instance as usize) else {
        crate::teb::set_last_error(e::CLASS_DOES_NOT_EXIST);
        return 0;
    };
    if wc.is_null() {
        return c.atom;
    }
    if !checked(wc, 1, true) || (!menu.is_null() && !checked(menu, 1, true)) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    let menu_name = c.menu_name.load(Ordering::Relaxed);
    if (!c.system && c.unicode != (ansi == FALSE)) || menu_name > u16::MAX as usize {
        // No synthetic cross-encoding procedure thunk or borrowed string.
        log::warn!("NtUserGetClassInfoEx: cross-encoding thunk or menu string is unavailable (ansi {ansi})");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let instance = if user_module() == Some(instance as usize) {
        0
    } else {
        instance as usize
    };
    class::fill_info(&c, wc, true);
    std::ptr::addr_of_mut!((*wc).instance).write_unaligned(instance);
    std::ptr::addr_of_mut!((*wc).class_name).write_unaligned(pointer);
    std::ptr::addr_of_mut!((*wc).menu_name).write_unaligned(menu_name);
    if !menu.is_null() {
        menu.write_unaligned(menu_name as *mut c_void);
    }
    c.atom
}

pub(super) unsafe fn unregister(
    name: *const UnicodeString,
    instance: HINSTANCE,
    menu: *mut *mut c_void,
) -> BOOL {
    if !menu.is_null() && !checked(menu, 1, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let Some((name, _)) = name_parts(name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(c) = lookup(name, instance as usize) else {
        crate::teb::set_last_error(e::CLASS_DOES_NOT_EXIST);
        return FALSE;
    };
    let result = class::UnregisterClassW(c.atom as LPCWSTR, instance);
    if result != FALSE && !menu.is_null() {
        menu.write_unaligned(c.menu_name.load(Ordering::Relaxed) as *mut c_void);
    }
    result
}

// Wine 12.0-rc2 dlls/user32/win.c, dlls/win32u/window.c,
// Copyright 1993, 1994 Alexandre Julliard (LGPL-2.1-or-later).
// NtUserCreateWindowEx has seventeen Win64 argument slots. The normal
// translated host call forwards sixteen. Home the register arguments and
// consume the complete call frame, including the final BOOL, before any
// class lookup or window callback can re-enter the guest.
crate::va::win64_varargs_thunk!(NtUserCreateWindowEx => create_window_entry, HWND);

unsafe extern "win64" fn create_window_entry(args: *const u64) -> HWND {
    #[cfg(not(target_arch = "x86_64"))]
    {
        let (lo, hi) = crate::incoming_rsp();
        if lo == 0 || args as u64 != lo || hi.saturating_sub(lo) < 17 * 8 {
            return create_error(err::ERROR_INVALID_PARAMETER);
        }
    }
    if !checked(args, 17, false) {
        return create_error(err::ERROR_NOACCESS);
    }
    create_with_slots(args.cast::<[u64; 17]>().read_unaligned())
}

fn create_error(code: u32) -> HWND {
    crate::teb::set_last_error(code);
    std::ptr::null_mut()
}

unsafe fn window_title(name: *const UnicodeString) -> Result<(Vec<u16>, usize), u32> {
    if name.is_null() {
        return Ok((Vec::new(), 0));
    }
    if !checked(name, 1, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let length = std::ptr::addr_of!((*name).length).read_unaligned();
    let maximum = std::ptr::addr_of!((*name).maximum_length).read_unaligned();
    let buffer = std::ptr::addr_of!((*name).buffer).read_unaligned();
    if length % 2 != 0 || length > maximum {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if length == 0 {
        return Ok((Vec::new(), buffer as usize));
    }
    let count = length as usize / 2;
    if !checked(buffer, count, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let text = crate::strings::read_wide_slice(buffer, count);
    if text.contains(&0) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok((text, buffer as usize))
}

pub(super) unsafe fn create_with_slots(args: [u64; 17]) -> HWND {
    use crate::user32::ws;
    const ERROR_TLW_WITH_WSCHILD: u32 = 1406;
    const EX_MDICHILD: u32 = 0x0040;

    let exstyle = args[0] as u32;
    let class_name = args[1] as *const UnicodeString;
    let version = args[2] as *const UnicodeString;
    let window_name = args[3] as *const UnicodeString;
    let style = args[4] as u32;
    let parent = args[9] as usize;
    let class_instance = args[11] as usize;
    let flags = args[13] as u32;
    let client_instance = args[14] as usize;
    let client_class = args[15] as usize;
    let ansi = args[16] as u32;

    // Only accept the pinned caller's ordinary form. Versioned aliases
    // and pre-built MDICREATESTRUCTs require different callback fixups.
    if flags != 0 || ansi > 1 || exstyle & EX_MDICHILD != 0 || !version.is_null() {
        log::warn!("NtUserCreateWindowEx: unsupported version, MDI or client flags {flags:#x} (ansi {ansi})");
        return create_error(err::ERROR_NOT_SUPPORTED);
    }
    let Some((name, _)) = name_parts(class_name) else {
        return create_error(err::ERROR_INVALID_PARAMETER);
    };
    let Some(registered) = lookup(name, class_instance) else {
        return create_error(e::CANNOT_FIND_WND_CLASS);
    };
    // The shared creation path emits a Unicode CREATESTRUCT. The Wine
    // caller has already converted ANSI input strings to counted UTF-16.
    if !registered.unicode && !registered.system {
        log::warn!("NtUserCreateWindowEx: private ANSI class needs an ANSI CREATESTRUCT");
        return create_error(err::ERROR_NOT_SUPPORTED);
    }
    let (title, name_ptr) = match window_title(window_name) {
        Ok(t) => t,
        Err(e) => return create_error(e),
    };
    if parent == 0 && style & (ws::CHILD | ws::POPUP) == ws::CHILD {
        return create_error(ERROR_TLW_WITH_WSCHILD);
    }
    if !matches!(parent, 0 | window::HWND_MESSAGE | window::DESKTOP_HWND) && !window::exists(parent)
    {
        return create_error(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let class_z;
    let class_ptr = if (1..=u16::MAX as usize).contains(&client_class) {
        if client_class != registered.atom as usize {
            return create_error(err::ERROR_INVALID_PARAMETER);
        }
        client_class
    } else {
        // WM_[NC]CREATE sees a terminated base class name. Never expose a
        // potentially unterminated descriptor or retain a caller's pointer.
        class_z = crate::strings::to_wide_z(&registered.name);
        class_z.as_ptr() as usize
    };
    window::create_window(window::CreateArgs {
        exstyle,
        class: class::ClassName::Atom(registered.atom),
        name: title,
        style,
        x: args[5] as i32,
        y: args[6] as i32,
        w: args[7] as i32,
        h: args[8] as i32,
        parent,
        menu: args[10] as usize,
        instance: if client_instance != 0 {
            client_instance
        } else {
            class_instance
        },
        param: args[12] as usize,
        class_ptr,
        name_ptr,
    }) as HWND
}
