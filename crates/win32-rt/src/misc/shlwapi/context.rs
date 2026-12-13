//! Shell shortcut menu helpers. Invocation behavior from ReactOS
//! dll/win32/shlwapi/utils.cpp, Copyright 2023–24 Katayama Hirofumi MZ
//! (LGPL-2.0-or-later). Win64 layout and constants from shobjidl.h.
//! SHForwardContextMenuMsg follows the Airesoft interface description.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{query, valid_table};
use crate::com::{com_call_slot, com_call_slot_raw, guid, Guid};
use crate::kernel32::string::mb_to_wide;
use crate::misc::shcore::IUnknown_SetSite;
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use crate::user32::{cursor, misc};
use std::ptr::null_mut;

const MENU2: Guid = guid("000214f4-0000-0000-c000-000000000046");
const MENU3: Guid = guid("bcfce0a0-ec17-11d0-8d10-00a0c90f2719");
const DEFAULT_ONLY: u32 = 1;
const EXTENDED_VERBS: u32 = 0x100;
const OPTIMIZE_FOR_INVOKE: u32 = 0x800;
const UNICODE: u32 = 0x4000;
const NO_UI: u32 = 0x400;
const CANCELED: HRESULT = 0x8007_04c7u32 as HRESULT;

#[repr(C)]
#[derive(Default)]
struct Command {
    size: DWORD,
    mask: DWORD,
    owner: HWND,
    verb: LPCSTR,
    params: LPCSTR,
    directory: LPCSTR,
    show: i32,
    hotkey: DWORD,
    icon: HANDLE,
    title: LPCSTR,
    wide_verb: LPCWSTR,
    wide_params: LPCWSTR,
    wide_directory: LPCWSTR,
    wide_title: LPCWSTR,
    point: [i32; 2],
}
const _: () = assert!(size_of::<Command>() == 104);

enum Request {
    Single {
        verb: LPCSTR,
        query_flags: u32,
        force_query: bool,
    },
    Alternatives {
        verbs: *const LPCSTR,
        count: u32,
    },
}

struct Context {
    menu: usize,
    target: LPVOID,
    site: LPVOID,
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            if !self.site.is_null() && valid_table(self.target, 0) {
                IUnknown_SetSite(self.target, null_mut());
            }
            if self.menu != 0 {
                misc::DestroyMenu(self.menu);
            }
        }
    }
}

impl Context {
    unsafe fn populate(&mut self, flags: u32) -> HRESULT {
        self.menu = misc::CreatePopupMenu();
        if self.menu == 0 {
            return E_OUTOFMEMORY;
        }
        if !valid_table(self.target, 3) {
            return E_POINTER;
        }
        com_call_slot_raw(
            self.target,
            3,
            &[self.menu as u64, 0, 1, 0x7fff, flags as u64],
        )
        .map_or(E_NOTIMPL, |hr| hr as HRESULT)
    }

    unsafe fn default_verb(&self) -> Option<LPCSTR> {
        let id = misc::GetMenuDefaultItem(self.menu, 0, 0);
        (id != u32::MAX).then(|| id.wrapping_sub(1) as u16 as LPCSTR)
    }

    unsafe fn invoke(&self, command: &Command) -> HRESULT {
        if !valid_table(self.target, 4) {
            return E_POINTER;
        }
        com_call_slot(self.target, 4, command as *const Command as u64, 0, 0)
    }
}

unsafe fn make_command(
    owner: HWND,
    mask: u32,
    verb: LPCSTR,
    single: bool,
    buffer: &mut [u16; 260],
) -> Result<Command, HRESULT> {
    let mut info = Command {
        size: size_of::<Command>() as u32,
        mask,
        owner,
        verb,
        show: 1,
        ..Command::default()
    };
    if single && owner.is_null() {
        info.mask |= NO_UI;
    }
    if verb as usize <= 0xffff {
        if single {
            info.wide_verb = verb.cast();
        }
        return Ok(info);
    }

    let bytes = checked_units(verb, DEFAULT_MAX_STR_LEN).map_err(|_| E_POINTER)?;
    if bytes.len() == DEFAULT_MAX_STR_LEN {
        return Err(E_INVALIDARG);
    }
    // The list form supplies lpVerbW only for strict ASCII verbs. The
    // single-command entry points also convert multibyte ACP strings.
    let count = if single {
        let Ok(wide) = mb_to_wide(0, 0, &bytes) else {
            return Ok(info);
        };
        if wide.len() >= buffer.len() {
            return Ok(info);
        }
        buffer[..wide.len()].copy_from_slice(&wide);
        wide.len()
    } else if bytes.is_ascii() {
        let count = bytes.len().min(buffer.len() - 1);
        for (ch, &byte) in buffer[..count].iter_mut().zip(&bytes) {
            *ch = byte as u16;
        }
        count
    } else {
        return Ok(info);
    };
    buffer[count] = 0;
    info.mask |= UNICODE;
    info.wide_verb = buffer.as_ptr();
    Ok(info)
}

unsafe fn run(owner: HWND, site: LPVOID, target: LPVOID, mask: DWORD, request: Request) -> HRESULT {
    if target.is_null() {
        return E_INVALIDARG;
    }
    if !valid_table(target, 4) {
        return E_POINTER;
    }
    let mut context = Context {
        menu: 0,
        target,
        site,
    };
    if !site.is_null() {
        IUnknown_SetSite(target, site);
    }
    let mut buffer = [0u16; 260];
    match request {
        Request::Single {
            mut verb,
            mut query_flags,
            force_query,
        } => {
            let numbered = verb as usize <= 0xffff;
            if numbered || force_query {
                if numbered {
                    query_flags |= DEFAULT_ONLY;
                } else {
                    let version = crate::kernel32::sysinfo::GetVersion();
                    if (version & 255, (version >> 8) & 255) >= (6, 1) {
                        query_flags |= OPTIMIZE_FOR_INVOKE;
                    }
                }
                let wait = cursor::LoadCursorW(null_mut(), 32514usize as LPCWSTR);
                let old = cursor::SetCursor(wait);
                let hr = context.populate(query_flags);
                cursor::SetCursor(old);
                if hr < 0 {
                    return hr;
                }
                if numbered {
                    if let Some(default) = context.default_verb() {
                        verb = default;
                    } else if verb.is_null() {
                        // No default command. Preserve QueryContextMenu's
                        // result without fabricating an invocation.
                        return hr;
                    }
                }
            }
            match make_command(owner, mask, verb, true, &mut buffer) {
                Ok(command) => context.invoke(&command),
                Err(hr) => hr,
            }
        }
        Request::Alternatives { verbs, count } => {
            if count > 0 && !accessible(verbs, count as usize, false) {
                return E_POINTER;
            }
            let mut hr = context.populate(if count == 0 { DEFAULT_ONLY } else { 0 });
            if hr < 0 {
                return hr;
            }
            for index in 0..count.max(1) {
                let verb = if count == 0 {
                    let Some(default) = context.default_verb() else {
                        return E_FAIL;
                    };
                    default
                } else {
                    let at = verbs.wrapping_add(index as usize);
                    if !accessible(at, 1, false) {
                        return E_POINTER;
                    }
                    let candidate = at.read_unaligned();
                    if candidate.is_null() {
                        return E_FAIL;
                    }
                    candidate
                };
                let command = match make_command(owner, mask, verb, false, &mut buffer) {
                    Ok(command) => command,
                    Err(hr) => return hr,
                };
                hr = context.invoke(&command);
                if hr >= 0 || hr == CANCELED {
                    break;
                }
            }
            hr
        }
    }
}

pub(super) unsafe extern "win64" fn IContextMenu_Invoke(
    target: LPVOID,
    owner: HWND,
    verb: LPCSTR,
    flags: UINT,
) -> BOOL {
    let request = Request::Single {
        verb,
        query_flags: flags,
        force_query: false,
    };
    (run(owner, null_mut(), target, 0, request) >= 0) as BOOL
}

pub(super) unsafe extern "win64" fn SHInvokeCommandOnContextMenu(
    owner: HWND,
    site: LPVOID,
    target: LPVOID,
    mask: DWORD,
    verb: LPCSTR,
) -> HRESULT {
    let request = Request::Single {
        verb,
        query_flags: EXTENDED_VERBS,
        force_query: true,
    };
    run(owner, site, target, mask, request)
}

pub(super) unsafe extern "win64" fn SHInvokeCommandsOnContextMenu(
    owner: HWND,
    site: LPVOID,
    target: LPVOID,
    mask: DWORD,
    verbs: *const LPCSTR,
    count: UINT,
) -> HRESULT {
    run(
        owner,
        site,
        target,
        mask,
        Request::Alternatives { verbs, count },
    )
}

pub(super) unsafe extern "win64" fn SHForwardContextMenuMsg(
    object: LPVOID,
    message: UINT,
    wparam: usize,
    lparam: isize,
    result: *mut isize,
    allow_menu2: BOOL,
) -> HRESULT {
    if object.is_null() {
        return E_FAIL;
    }
    if !result.is_null() && !accessible(result, 1, true) {
        return E_POINTER;
    }
    let (target, slot) = match query(object, &MENU3) {
        Ok(menu) => (menu, 7),
        Err(hr) if allow_menu2 == FALSE => return hr,
        Err(_) => match query(object, &MENU2) {
            Ok(menu) => (menu, 6),
            Err(hr) => return hr,
        },
    };
    if !valid_table(target.as_ptr(), slot) {
        return E_POINTER;
    }
    let args = [message as u64, wparam as u64, lparam as u64, result as u64];
    let hr = com_call_slot_raw(target.as_ptr(), slot, &args[..slot - 3])
        .map_or(E_NOTIMPL, |raw| raw as HRESULT);
    if slot == 7 {
        return hr;
    }
    if !result.is_null() {
        result.write_unaligned(0);
    }
    if hr == S_OK {
        S_FALSE
    } else {
        hr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[repr(C)]
    #[derive(Default)]
    struct Handler {
        table: *const usize,
        modern: bool,
        refs: i32,
        queried: u32,
        active: usize,
        verbs: Vec<(usize, u32, String)>,
        message: (u32, usize, isize),
    }

    unsafe extern "win64" fn qi(this: *mut Handler, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        out.write_unaligned(null_mut());
        let id = iid.read_unaligned();
        if id == MENU2 || (id == MENU3 && (*this).modern) {
            (*this).refs += 1;
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn release(this: *mut Handler) -> u32 {
        (*this).refs -= 1;
        (*this).refs as u32
    }
    unsafe extern "win64" fn populate(
        this: *mut Handler,
        menu: usize,
        position: u32,
        first: u32,
        last: u32,
        flags: u32,
    ) -> HRESULT {
        (*this).queried = flags;
        (*this).active = menu;
        if (position, first, last) != (0, 1, 0x7fff) {
            return E_INVALIDARG;
        }
        let title = [65u16, 0];
        if misc::AppendMenuW(menu, 0, 9, title.as_ptr()) == 0
            || misc::SetMenuDefaultItem(menu, 9, 0) == 0
        {
            return E_FAIL;
        }
        9
    }
    unsafe extern "win64" fn invoke(this: *mut Handler, raw: *const Command) -> HRESULT {
        let cmd = raw.read_unaligned();
        if cmd.size != 104 || cmd.show != 1 {
            return E_INVALIDARG;
        }
        let text = if cmd.wide_verb as usize > 0xffff {
            crate::strings::from_wide(cmd.wide_verb)
        } else {
            String::new()
        };
        let hr = match text.as_str() {
            "fail" => E_FAIL,
            "cancel" => CANCELED,
            _ => S_OK,
        };
        (*this).verbs.push((cmd.verb as usize, cmd.mask, text));
        hr
    }
    unsafe extern "win64" fn legacy(this: *mut Handler, msg: u32, w: usize, l: isize) -> HRESULT {
        (*this).message = (msg, w, l);
        S_OK
    }
    unsafe extern "win64" fn modern(
        this: *mut Handler,
        msg: u32,
        w: usize,
        l: isize,
        out: *mut isize,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0x1234_5678_9abc);
        }
        legacy(this, msg, w, l)
    }
    fn table() -> [usize; 8] {
        [
            qi as *const () as usize,
            0,
            release as *const () as usize,
            populate as *const () as usize,
            invoke as *const () as usize,
            0,
            legacy as *const () as usize,
            modern as *const () as usize,
        ]
    }

    #[test]
    fn invokes_default_id_and_restores_temporary_menu() {
        unsafe {
            let slots = table();
            let mut menu = Handler {
                table: slots.as_ptr(),
                ..Handler::default()
            };
            let target = (&raw mut menu).cast();
            assert_eq!(IContextMenu_Invoke(target, null_mut(), null(), 0x40), TRUE);
            assert_eq!(menu.queried, 0x41);
            assert_eq!(menu.verbs, [(8, NO_UI, String::new())]);
            assert_eq!(misc::IsMenu(menu.active), FALSE);
            menu.queried = 0;
            let open = b"open\0".as_ptr();
            assert_eq!(IContextMenu_Invoke(target, null_mut(), open, 0x40), TRUE);
            assert_eq!(menu.queried, 0);
            assert_eq!(menu.verbs[1].2, "open");
            assert_eq!(menu.verbs[1].1, NO_UI | UNICODE);
            assert_eq!(
                SHInvokeCommandOnContextMenu(null_mut(), null_mut(), target, 0x40, open),
                S_OK
            );
            assert_ne!(menu.queried & EXTENDED_VERBS, 0);
            assert_eq!(menu.verbs[2].1, 0x40 | NO_UI | UNICODE);
            assert_eq!(misc::IsMenu(menu.active), FALSE);
        }
    }

    #[test]
    fn alternatives_fall_back_only_on_non_cancellation_errors() {
        unsafe {
            let slots = table();
            let mut menu = Handler {
                table: slots.as_ptr(),
                ..Handler::default()
            };
            let target = (&raw mut menu).cast();
            let run = |verbs, count| {
                SHInvokeCommandsOnContextMenu(null_mut(), null_mut(), target, 0, verbs, count)
            };
            let verbs = [b"fail\0".as_ptr(), b"cancel\0".as_ptr(), b"ok\0".as_ptr()];
            assert_eq!(run(verbs.as_ptr(), 3), CANCELED);
            assert_eq!(menu.verbs.len(), 2);
            assert_eq!(menu.verbs[0].2, "fail");
            assert_eq!(menu.verbs[1].1, UNICODE);
            assert_eq!(run(verbs.as_ptr().add(2), 1), S_OK);
            assert_eq!(menu.verbs[2].2, "ok");
            assert_eq!(run(null(), 1), E_POINTER);
            assert_eq!(run(null(), 0), S_OK);
            assert_eq!(menu.verbs[3].0, 8);
            assert_eq!(menu.queried, DEFAULT_ONLY);
            assert_eq!(misc::IsMenu(menu.active), FALSE);
        }
    }

    #[test]
    fn menu_messages_preserve_pointer_width_and_only_fall_back_on_request() {
        unsafe {
            let slots = table();
            let mut menu = Handler {
                table: slots.as_ptr(),
                ..Handler::default()
            };
            let target = (&raw mut menu).cast();
            let mut raw = [0xccu8; 10];
            let output = raw.as_mut_ptr().add(1).cast::<isize>();
            let message = (0x120, 0x1234_5678_9abc, -0x8000_0001);
            let send = |allow| {
                SHForwardContextMenuMsg(target, message.0, message.1, message.2, output, allow)
            };
            assert_eq!(send(FALSE), E_NOINTERFACE);
            assert_eq!(raw, [0xcc; 10]);
            assert_eq!(send(TRUE), S_FALSE);
            assert_eq!(menu.message, message);
            assert_eq!(output.read_unaligned(), 0);
            menu.modern = true;
            assert_eq!(send(FALSE), S_OK);
            assert_eq!(output.read_unaligned(), 0x1234_5678_9abc);
            assert_eq!([raw[0], raw[9]], [0xcc; 2]);
            assert_eq!(menu.refs, 0);
        }
    }
}
