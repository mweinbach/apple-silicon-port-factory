//! MessageBoxEx / MessageBoxIndirect. Based on Wine 12.0-rc2
//! dlls/user32/msgbox.c, Copyright 1995 Bernd Schmidt, 2004 Ivan Leo Puoti
//! and Juan Lang. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Use the existing platform alert bridge. The runtime has one neutral
//! button resource set, matching Wine's neutral-dialog fallback when a
//! requested language has no localized template. Captions and text may be
//! embedded RT_STRING IDs, including when the entry point is ANSI.

use super::*;

mod help291;
mod timeout;
pub use timeout::{MessageBoxTimeoutA, MessageBoxTimeoutW};

const MB_USERICON: u32 = 0x80;
const MB_TASKMODAL: u32 = 0x2000;
const MB_HELP: u32 = 0x4000;
const MB_DEFAULT_DESKTOP_ONLY: u32 = 0x20000;
const MB_SERVICE_NOTIFICATION: u32 = 0x200000;
const MSGBOXPARAMS_SIZE: usize = 80;

struct Request {
    owner: usize,
    text: Option<String>,
    caption: Option<String>,
    style: u32,
    language: u16,
    context_help_id: usize,
    help_callback: usize,
}

unsafe fn label(instance: usize, raw: usize, ansi: bool) -> Result<Option<String>, u32> {
    if raw == 0 {
        return Ok(None);
    }
    if raw <= u16::MAX as usize {
        if instance == 0 && crate::try_loader().is_none() {
            return Ok(None);
        }
        let mut ptr: *const u16 = std::ptr::null();
        let len = LoadStringW(
            instance as HINSTANCE,
            raw as u32,
            (&mut ptr as *mut *const u16).cast(),
            0,
        );
        if len <= 0 {
            return Ok(None);
        }
        if !guest::valid(ptr as usize, len as usize * 2, false) {
            return Err(e::NOACCESS);
        }
        let units = (0..len as usize)
            .map(|k| ptr.add(k).read_unaligned())
            .take_while(|c| *c != 0)
            .collect::<Vec<_>>();
        return Ok(Some(String::from_utf16_lossy(&units)));
    }
    guest::text(raw as *const u8, ansi, 1 << 20)
        .map(Some)
        .ok_or(e::NOACCESS)
}

impl Request {
    unsafe fn read(
        owner: usize,
        instance: usize,
        text: usize,
        caption: usize,
        style: u32,
        language: u16,
        ansi: bool,
    ) -> Result<Self, u32> {
        Self::read_ex(owner, instance, text, caption, style, language, 0, 0, ansi, false)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn read_ex(
        owner: usize,
        instance: usize,
        text: usize,
        caption: usize,
        style: u32,
        language: u16,
        context_help_id: usize,
        help_callback: usize,
        ansi: bool,
        allow_help: bool,
    ) -> Result<Self, u32> {
        if style & MB_TYPEMASK > 6 || style & 0x3000 == 0x3000 {
            return Err(e::INVALID_FLAGS);
        }
        let unsupported_mask = if allow_help {
            MB_DEFAULT_DESKTOP_ONLY | MB_SERVICE_NOTIFICATION
        } else {
            MB_HELP | MB_DEFAULT_DESKTOP_ONLY | MB_SERVICE_NOTIFICATION
        };
        if style & unsupported_mask != 0 || style & MB_ICONMASK == MB_USERICON {
            // Alternate desktops and custom icon resources are not supported;
            // finite MessageBoxTimeout also rejects MB_HELP.
            log::warn!("MessageBoxEx: unsupported desktop, help or user-icon style {style:#x}");
            return Err(e::NOT_SUPPORTED);
        }
        if owner != 0 {
            let w = window::get(owner).ok_or(e::INVALID_WINDOW_HANDLE)?;
            if w.tid != crate::teb::thread_id() {
                return Err(e::WINDOW_OF_OTHER_THREAD);
            }
        }
        let text = label(instance, text, ansi)?;
        let caption = label(instance, caption, ansi)?;
        Ok(Self {
            owner,
            text,
            caption,
            style,
            language,
            context_help_id,
            help_callback,
        })
    }

    unsafe fn indirect(raw: *const u8, ansi: bool) -> Result<Self, u32> {
        if !guest::valid(raw as usize, 4, false)
            || raw.cast::<u32>().read_unaligned() != MSGBOXPARAMS_SIZE as u32
        {
            return Err(e::INVALID_PARAMETER);
        }
        if !guest::valid(raw as usize, MSGBOXPARAMS_SIZE, false) {
            return Err(e::NOACCESS);
        }
        let word = |offset| raw.add(offset).cast::<usize>().read_unaligned();
        let dword = |offset| raw.add(offset).cast::<u32>().read_unaligned();
        Self::read_ex(
            word(8),
            word(16),
            word(24),
            word(32),
            dword(40),
            dword(72) as u16,
            word(56),
            word(64),
            ansi,
            true,
        )
    }

    unsafe fn present(
        self,
        display: impl FnOnce(Option<String>, Option<String>, u32) -> i32,
    ) -> i32 {
        struct Disabled(Vec<usize>);
        impl Drop for Disabled {
            fn drop(&mut self) {
                let result_error = crate::teb::last_error();
                for &h in self.0.iter().rev() {
                    if window::exists(h) {
                        unsafe {
                            window::EnableWindow(h as HWND, TRUE);
                        }
                    }
                }
                set_error(result_error);
            }
        }
        let mut restore = Disabled(Vec::new());
        let candidates = if self.owner != 0 {
            vec![self.owner]
        } else if self.style & MB_TASKMODAL != 0 {
            window::top_level_windows()
        } else {
            Vec::new()
        };
        let tid = crate::teb::thread_id();
        for h in candidates {
            let Some(w) = window::get(h) else { continue };
            if w.tid != tid || w.data().message_only {
                continue;
            }
            if window::IsWindowEnabled(h as HWND) != FALSE
                && window::EnableWindow(h as HWND, FALSE) == FALSE
            {
                restore.0.push(h);
            }
        }
        if self.language != 0 && self.language & 0x3ff != 9 {
            log::debug!(
                "MessageBoxEx: language {:#x} uses neutral button resources",
                self.language
            );
        }
        display(self.text, self.caption, self.style)
    }
}

unsafe fn show(request: Result<Request, u32>) -> i32 {
    match request {
        Ok(value)
            if value.style & MB_HELP != 0
                || value.help_callback != 0
                || value.context_help_id != 0 =>
        {
            help291::show_modal_help(value)
        }
        Ok(value) => value.present(message_box),
        Err(err) => {
            set_error(err);
            0
        }
    }
}

pub unsafe extern "win64" fn MessageBoxExA(
    owner: HWND,
    text: LPCSTR,
    caption: LPCSTR,
    style: u32,
    language: u16,
) -> i32 {
    show(Request::read_ex(
        owner as usize,
        0,
        text as usize,
        caption as usize,
        style,
        language,
        0,
        0,
        true,
        true,
    ))
}

pub unsafe extern "win64" fn MessageBoxExW(
    owner: HWND,
    text: LPCWSTR,
    caption: LPCWSTR,
    style: u32,
    language: u16,
) -> i32 {
    show(Request::read_ex(
        owner as usize,
        0,
        text as usize,
        caption as usize,
        style,
        language,
        0,
        0,
        false,
        true,
    ))
}

pub unsafe extern "win64" fn MessageBoxIndirectA(raw: *const u8) -> i32 {
    show(Request::indirect(raw, true))
}

pub unsafe extern "win64" fn MessageBoxIndirectW(raw: *const u8) -> i32 {
    show(Request::indirect(raw, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msgbox_ex_and_indirect_abi_and_noninteractive_rejections() {
        let _: unsafe extern "win64" fn(HWND, LPCSTR, LPCSTR, u32, u16) -> i32 = MessageBoxExA;
        let _: unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, u16) -> i32 = MessageBoxExW;
        let _: unsafe extern "win64" fn(*const u8) -> i32 = MessageBoxIndirectA;
        for (name, target) in [
            ("MessageBoxExA", MessageBoxExA as *const ()),
            ("MessageBoxExW", MessageBoxExW as *const ()),
            ("MessageBoxIndirectA", MessageBoxIndirectA as *const ()),
            ("MessageBoxIndirectW", MessageBoxIndirectW as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(target));
        }
        unsafe {
            assert_eq!(MessageBoxIndirectW(std::ptr::null()), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                MessageBoxExA(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    MB_DEFAULT_DESKTOP_ONLY,
                    0
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(
                MessageBoxExA(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    MB_HELP,
                    0
                ),
                0
            );
            assert_eq!(
                crate::teb::last_error(),
                e::REQUIRES_INTERACTIVE_WINDOWSTATION
            );
            assert_eq!(
                MessageBoxExW(
                    usize::MAX as HWND,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0x409
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            let bad = 79u32;
            assert_eq!(MessageBoxIndirectA((&bad as *const u32).cast()), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        }
    }

    #[test]
    fn unaligned_indirect_message_keeps_strings_and_restores_modal_owner() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "MessageBoxOwner",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let mut raw = [0u8; 82];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(80);
            p.add(8).cast::<usize>().write_unaligned(h);
            p.add(24)
                .cast::<usize>()
                .write_unaligned(c"Question?".as_ptr() as usize);
            p.add(32)
                .cast::<usize>()
                .write_unaligned(c"Title".as_ptr() as usize);
            p.add(40).cast::<u32>().write_unaligned(0x104);
            p.add(72).cast::<u32>().write_unaligned(0x409);
            let q = Request::indirect(p, true).unwrap();
            assert_eq!(q.language, 0x409);
            raw.fill(0xff);
            assert_eq!(
                q.present(|text, title, style| {
                    assert_eq!(text.as_deref(), Some("Question?"));
                    assert_eq!(title.as_deref(), Some("Title"));
                    assert_eq!(style, 0x104);
                    assert_eq!(window::IsWindowEnabled(h as HWND), FALSE);
                    IDNO
                }),
                IDNO
            );
            assert_eq!(window::IsWindowEnabled(h as HWND), TRUE);
            assert_eq!(window::DestroyWindow(h as HWND), TRUE);
        }
    }
}
