//! Shell message dialogs adapted from Wine 12.0-rc2.
//! dlls/shlwapi/ordinal.c — Copyright 1997 Marcus Meissner, 1998 Jürgen
//! Schmied, 2001-2003 Jon Griffiths.
//! dlls/shlwapi/msgbox.c — Copyright 2004 Jon Griffiths.
//! dlls/ntdll/rtlstr.c — Copyright 1996-1998 Marcus Meissner,
//! 2000 Alexandre Julliard, 2003 Thomas Mertes.
//! dlls/kernel32/tests/format_msg.c — Copyright 2002 Mike McCormack for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Also see the Microsoft Learn ShellMessageBoxW and SHMessageBoxCheckW
//! contracts for owner captions, the modern registry path and button IDs.

use crate::kernel32::process;
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::{read_wide_units_z, to_wide_z};
use crate::types::*;
use crate::user32::{misc as ui, window, LPARAM, LRESULT, WPARAM};
use crate::va::win64_varargs_thunk;
use std::ptr::{null, null_mut};

const FIXED: usize = 5;
const MAX_INSERTS: usize = 99;
const MAX_MESSAGE_BYTES: usize = 65536;
const MAX_REG_VALUE: usize = 256; // REGSTR_MAX_VALUE_LENGTH (regstr.h)

unsafe fn text(ptr: usize, wide: bool, limit: usize) -> Result<String, u32> {
    if ptr <= 0xffff {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if wide {
        let ptr = ptr as LPCWSTR;
        let units = checked_units(ptr, limit)?;
        if units.len() >= limit {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        Ok(String::from_utf16_lossy(&units))
    } else {
        let ptr = ptr as LPCSTR;
        let bytes = checked_units(ptr, limit)?;
        if bytes.len() >= limit {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

// RT_STRING entries are length-prefixed. A zero-capacity LoadStringW returns
// a view with no terminator, possibly followed immediately by another entry.
unsafe fn resource(instance: HINSTANCE, id: u32) -> Result<String, u32> {
    let mut value: LPCWSTR = null();
    let len = ui::LoadStringW(instance, id, (&mut value as *mut LPCWSTR).cast(), 0);
    if len <= 0 || value.is_null() {
        return Err(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    }
    Ok(String::from_utf16_lossy(&read_wide_units_z(
        value,
        len as usize,
    )))
}

unsafe fn caption(instance: HINSTANCE, owner: HWND, ptr: usize, wide: bool) -> Result<String, u32> {
    if (1..=0xffff).contains(&ptr) {
        return resource(instance, ptr as u32);
    }
    if !owner.is_null() {
        let len = window::GetWindowTextLengthW(owner);
        if len > 0 {
            if len as usize >= MAX_MESSAGE_BYTES {
                return Err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            let mut title = vec![0; len as usize + 1];
            let copied = window::GetWindowTextW(owner, title.as_mut_ptr(), len + 1);
            if copied > 0 {
                title.truncate(copied as usize);
                return Ok(String::from_utf16_lossy(&title));
            }
        }
    }
    if ptr == 0 {
        Ok(String::new())
    } else {
        text(ptr, wide, MAX_MESSAGE_BYTES)
    }
}

// Numbered FormatMessage inserts use a Win64 va_list. Keep a mapping instead
// of eagerly reading preceding slots. Width and precision stars advance the
// physical cursor and replace one logical slot in the va_list form (Wine's
// ntdll/rtlstr.c add_format). ARRAY and va_list disagree for repeated stars.
struct InsertSlots {
    raw: *const u64,
    available: usize,
    logical: [usize; MAX_INSERTS + 2],
    last: usize,
    next: usize,
}

impl InsertSlots {
    unsafe fn get(&mut self, index: usize) -> Result<u64, u32> {
        if self.raw.is_null() || index == 0 || index > self.logical.len() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        while self.last < index {
            if self.next >= self.available {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            self.logical[self.last] = self.next;
            self.last += 1;
            self.next += 1;
        }
        let physical = self.logical[index - 1];
        if !accessible(self.raw, physical + 1, false) {
            return Err(err::ERROR_NOACCESS);
        }
        Ok(self.raw.add(physical).read_unaligned())
    }

    unsafe fn take(&mut self, index: usize, stars: usize) -> Result<[u64; 3], u32> {
        let mut values = [self.get(index)?, 0, 0];
        if stars != 0 {
            if stars == 2 {
                values[1] = self.get(self.last + 1)?;
            }
            self.last -= 1;
            values[stars] = self.get(self.last + 1)?;
            if values[..stars]
                .iter()
                .any(|&n| (n as i32).unsigned_abs() > u16::MAX as u32)
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
        }
        Ok(values)
    }
}

// Validate one printf conversion before passing it to the CRT. No write
// conversions, extra arguments or unbounded padding may slip into the call.
fn insert_spec(spec: &str, wide: bool) -> Result<(String, usize), u32> {
    if spec.is_empty() || spec.len() > 30 || !spec.is_ascii() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (body, verb) = spec.split_at(spec.len() - 1);
    let mut rest = body.trim_start_matches(['-', '+', '#', ' ', '0']);
    let mut stars = 0;
    for field in 0..2 {
        if field == 1 {
            let Some(precision) = rest.strip_prefix('.') else {
                break;
            };
            rest = precision;
        }
        if let Some(after) = rest.strip_prefix('*') {
            stars += 1;
            rest = after;
            continue;
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 0 && rest[..digits].parse::<u16>().is_err() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        rest = &rest[digits..];
    }
    match verb {
        "s" | "S" | "c" | "C" => {
            let lower = match rest {
                "" => verb == "s" || verb == "c",
                "h" => !wide,
                "w" | "l" => wide,
                _ => return Err(err::ERROR_INVALID_PARAMETER),
            };
            let mut normalized = body[..body.len() - rest.len()].to_owned();
            let ch = verb.as_bytes()[0];
            normalized.push(if lower {
                ch.to_ascii_lowercase()
            } else {
                ch.to_ascii_uppercase()
            } as char);
            Ok((normalized, stars))
        }
        "u" | "i" | "d" | "x" | "X" | "o" | "p"
            if matches!(
                rest,
                "" | "h" | "hh" | "l" | "ll" | "I" | "I32" | "I64" | "z"
            ) =>
        {
            Ok((spec.to_owned(), stars))
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

// The shared FormatMessage formatter handles simple inserts. Render decorated
// ones with the checked Win32 CRT path, then quote literal '%' characters so
// that an inserted string cannot be interpreted as another FormatMessage.
unsafe fn decorated(spec: &str, wide: bool, values: &[u64; 3]) -> Result<String, u32> {
    let fmt = format!("%{spec}");
    let args = values.as_ptr().cast();
    let rendered = if wide {
        crate::ucrt::printf::format_wide_va(to_wide_z(&fmt).as_ptr(), args)
            .map(|units| String::from_utf16_lossy(&units))
    } else {
        let mut bytes = fmt.into_bytes();
        bytes.push(0);
        crate::ucrt::printf::format_narrow_va(bytes.as_ptr(), args)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    rendered
        .map(|s| s.replace('%', "%%"))
        .ok_or(err::ERROR_INVALID_PARAMETER)
}

// Even a literal needs a non-null array for FormatMessage to expand %%/%n.
unsafe fn stage_inserts(
    fmt: &str,
    wide: bool,
    raw: *const u64,
    available: usize,
) -> Result<(String, [u64; MAX_INSERTS]), u32> {
    let mut slots = InsertSlots {
        raw,
        available,
        logical: [0; MAX_INSERTS + 2],
        last: 0,
        next: 0,
    };
    let mut args = [0; MAX_INSERTS];
    let mut used = 0;
    let mut string_bytes = 0;
    let mut source = String::with_capacity(fmt.len());
    let fmt = fmt
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n");
    let mut rest = fmt.as_str();
    while let Some((literal, escape)) = rest.split_once('%') {
        source.push_str(literal);
        let mut chars = escape.chars();
        match chars.next() {
            None => return Err(err::ERROR_INVALID_PARAMETER),
            Some('0') => {
                rest = "";
                break;
            }
            Some('r') => {
                source.push('\r');
                rest = chars.as_str();
            }
            Some(ch @ '1'..='9') => {
                let mut index = ch as usize - '0' as usize;
                rest = chars.as_str();
                if let Some(&digit @ b'0'..=b'9') = rest.as_bytes().first() {
                    index = index * 10 + (digit - b'0') as usize;
                    rest = &rest[1..];
                }
                let spec = if let Some(after) = rest.strip_prefix('!') {
                    let (spec, tail) = after.split_once('!').ok_or(err::ERROR_INVALID_PARAMETER)?;
                    rest = tail;
                    spec
                } else {
                    "s"
                };
                let (spec, stars) = insert_spec(spec, wide)?;
                let values = slots.take(index, stars)?;
                let value = values[stars];
                let string = spec.ends_with(['s', 'S']);
                if string && value != 0 {
                    let input = text(
                        value as usize,
                        wide == spec.ends_with('s'),
                        MAX_MESSAGE_BYTES,
                    )?;
                    // Cap repeated inserts before the shared formatter allocates
                    // an intermediate String that a 64K output cannot hold.
                    if spec.len() == 1 {
                        string_bytes += if wide {
                            input.encode_utf16().count() * 2
                        } else {
                            input.len()
                        };
                        if string_bytes >= MAX_MESSAGE_BYTES {
                            return Err(err::ERROR_INSUFFICIENT_BUFFER);
                        }
                    }
                }
                let plain = matches!(spec.as_str(), "s" | "S" | "i" | "d" | "u" | "x" | "X" | "p");
                if plain && string && value == 0 {
                    source.push_str("(null)");
                } else if plain && used < MAX_INSERTS {
                    // Different numbered inserts may refer to the same value.
                    // Conversely, a repeated logical index may have advanced.
                    let physical = args[..used]
                        .iter()
                        .position(|v| *v == value)
                        .unwrap_or_else(|| {
                            args[used] = value;
                            used += 1;
                            used - 1
                        });
                    source.push_str(&format!("%{}!{spec}!", physical + 1));
                } else {
                    source.push_str(&decorated(&spec, wide, &values)?);
                }
            }
            Some(ch) => {
                source.push('%');
                source.push(ch);
                rest = chars.as_str();
            }
        }
        if source.len() > MAX_MESSAGE_BYTES * 3 {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
    }
    source.push_str(rest);
    Ok((source, args))
}

unsafe fn format_text(
    fmt: &str,
    wide: bool,
    slots: *const u64,
    available: usize,
) -> Result<String, u32> {
    const FROM_STRING_ARRAY: u32 = 0x400 | 0x2000;
    let (source, args) = stage_inserts(fmt, wide, slots, available)?;
    // A successful empty expansion (e.g. "%0") also returns zero.
    let previous = crate::teb::last_error();
    crate::teb::set_last_error(0);
    let output = if wide {
        let mut out = vec![0u16; MAX_MESSAGE_BYTES / 2];
        let source = to_wide_z(&source);
        let n = process::FormatMessageW(
            FROM_STRING_ARRAY,
            source.as_ptr().cast(),
            0,
            0,
            out.as_mut_ptr(),
            out.len() as u32,
            args.as_ptr(),
        );
        String::from_utf16_lossy(&out[..n as usize])
    } else {
        let mut out = vec![0u8; MAX_MESSAGE_BYTES];
        let mut source = source.into_bytes();
        source.push(0);
        let n = process::FormatMessageA(
            FROM_STRING_ARRAY,
            source.as_ptr().cast(),
            0,
            0,
            out.as_mut_ptr(),
            out.len() as u32,
            args.as_ptr(),
        );
        String::from_utf8_lossy(&out[..n as usize]).into_owned()
    };
    let error = crate::teb::last_error();
    if output.is_empty() && error != 0 {
        return Err(error);
    }
    crate::teb::set_last_error(previous);
    Ok(output)
}

struct ShellDialog {
    owner: HWND,
    title: String,
    body: String,
    style: u32,
}

unsafe fn prepare_dialog(
    slots: *const u64,
    available: usize,
    wide: bool,
) -> Result<ShellDialog, u32> {
    if slots.is_null() || available < FIXED {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !accessible(slots, FIXED, false) {
        return Err(err::ERROR_NOACCESS);
    }
    let available = crate::heap::size(slots.cast_mut().cast())
        .map_or(available, |bytes| available.min(bytes / 8));
    let instance = slots.read_unaligned() as HINSTANCE;
    let owner = slots.add(1).read_unaligned() as HWND;
    let ptr = slots.add(2).read_unaligned() as usize;
    let title = slots.add(3).read_unaligned() as usize;
    let style = slots.add(4).read_unaligned() as u32;
    let fmt = if ptr <= 0xffff {
        resource(instance, ptr as u32)?
    } else {
        text(ptr, wide, MAX_MESSAGE_BYTES)?
    };
    let body = format_text(&fmt, wide, slots.add(FIXED), available - FIXED)?;
    let title = caption(instance, owner, title, wide)?;
    Ok(ShellDialog {
        owner,
        title,
        body,
        style,
    })
}

unsafe fn shell_box(slots: *const u64, wide: bool) -> i32 {
    let (lo, hi) = crate::incoming_rsp();
    let available = if lo != 0 && lo == slots as u64 {
        (hi.saturating_sub(lo) / 8) as usize
    } else if cfg!(target_arch = "x86_64") {
        // The naked thunk points at the caller's real home area.
        FIXED + MAX_INSERTS + 2
    } else {
        // Direct native calls use the thunk's twelve-slot local array.
        12
    };
    let dialog = match prepare_dialog(slots, available, wide) {
        Ok(dialog) => dialog,
        Err(error) => {
            crate::teb::set_last_error(error);
            return 0;
        }
    };
    if wide {
        let title = to_wide_z(&dialog.title);
        let text = to_wide_z(&dialog.body);
        ui::MessageBoxW(dialog.owner, text.as_ptr(), title.as_ptr(), dialog.style)
    } else {
        let mut title = dialog.title.into_bytes();
        let mut text = dialog.body.into_bytes();
        title.push(0);
        text.push(0);
        ui::MessageBoxA(dialog.owner, text.as_ptr(), title.as_ptr(), dialog.style)
    }
}

unsafe extern "win64" fn shell_message_box_a_impl(slots: *const u64) -> i32 {
    shell_box(slots, false)
}

unsafe extern "win64" fn shell_message_box_w_impl(slots: *const u64) -> i32 {
    shell_box(slots, true)
}

win64_varargs_thunk!(ShellMessageBoxA => shell_message_box_a_impl);
win64_varargs_thunk!(ShellMessageBoxW => shell_message_box_w_impl);

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const SUPPRESS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\LowRegistry\DontShowMeThisDialogAgain";
const LEGACY_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\DontShowMeThisDialogAgain";

unsafe fn suppression_id(ptr: usize, wide: bool) -> Result<Vec<u16>, u32> {
    // The limit includes the terminator. The ANSI ACP in this runtime is UTF-8.
    let id = text(
        ptr,
        wide,
        if wide {
            MAX_REG_VALUE
        } else {
            MAX_REG_VALUE * 3
        },
    )?;
    let units = to_wide_z(&id);
    if units.len() <= 1 || units.len() > MAX_REG_VALUE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(units)
}

unsafe fn suppressed(id: &[u16]) -> bool {
    // Wine uses the old Explorer key. An explicit modern preference takes
    // priority, including re-enabling a formerly suppressed dialog.
    let fallback =
        super::SHRegGetBoolUSValueW(to_wide_z(LEGACY_KEY).as_ptr(), id.as_ptr(), FALSE, TRUE);
    super::SHRegGetBoolUSValueW(
        to_wide_z(SUPPRESS_KEY).as_ptr(),
        id.as_ptr(),
        FALSE,
        fallback,
    ) == FALSE
}

unsafe fn suppress(id: &[u16]) {
    // Only the flag is persisted under HKCU. The next caller supplies its
    // own default, which may differ from the button that was just clicked.
    let zero = 0u32;
    let status = crate::misc::shcore::SHSetValueW(
        HKCU,
        to_wide_z(SUPPRESS_KEY).as_ptr(),
        id.as_ptr(),
        4, /* REG_DWORD */
        (&zero as *const u32).cast(),
        4,
    );
    if status != 0 {
        log::warn!("SHMessageBoxCheck could not save the suppression flag (error {status})");
    }
}

// TASKDIALOGCONFIG uses one-byte packing on Win64 (commctrl.h).
#[repr(C, packed)]
struct TaskConfig {
    size: u32,
    owner: HWND,
    instance: HINSTANCE,
    flags: u32,
    buttons: u32,
    title: LPCWSTR,
    icon: usize,
    instruction: LPCWSTR,
    content: LPCWSTR,
    button_count: u32,
    custom_buttons: usize,
    default_button: i32,
    radio_count: u32,
    radios: usize,
    default_radio: i32,
    verification: LPCWSTR,
    expanded: LPCWSTR,
    expand_text: LPCWSTR,
    collapse_text: LPCWSTR,
    footer_icon: usize,
    footer: LPCWSTR,
    callback: usize,
    data: isize,
    width: u32,
}
const _: () = assert!(std::mem::size_of::<TaskConfig>() == 160);

fn task_config(
    owner: HWND,
    title: LPCWSTR,
    body: LPCWSTR,
    checkbox: LPCWSTR,
    style: u32,
) -> Result<TaskConfig, u32> {
    if style & !0xff != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let buttons = match style & 0xf {
        0 => 1,     // MB_OK
        1 => 1 | 8, // MB_OKCANCEL
        4 => 2 | 4, // MB_YESNO
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    let icon = match style & 0xf0 {
        0 => 0,
        0x10 => 0xfffe,        // TD_ERROR_ICON
        0x20 | 0x40 => 0xfffd, // TD_INFORMATION_ICON (no question icon in task dialogs)
        0x30 => 0xffff,        // TD_WARNING_ICON
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    Ok(TaskConfig {
        size: std::mem::size_of::<TaskConfig>() as u32,
        owner,
        title,
        content: body,
        verification: checkbox,
        buttons,
        icon,
        flags: 8, // TDF_ALLOW_DIALOG_CANCELLATION, even for MB_OK or MB_YESNO
        // All optional fields are integer or pointer slots, valid at zero.
        ..unsafe { std::mem::zeroed() }
    })
}

unsafe fn show_task(config: &TaskConfig) -> Result<(i32, bool), u32> {
    let mut button = 0;
    let mut checked = FALSE;
    let hr = crate::misc::uxtheme::TaskDialogIndirect(
        (config as *const TaskConfig).cast(),
        &mut button,
        null_mut(),
        &mut checked,
    );
    if hr < 0 {
        return Err(if hr as u32 >> 16 == 0x8007 {
            hr as u32 & 0xffff
        } else {
            err::ERROR_INVALID_DATA
        });
    }
    if !matches!(button, 1 | 2 | 6 | 7) {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok((button, checked != FALSE))
}

unsafe fn check_box(
    owner: HWND,
    body: usize,
    title: usize,
    style: u32,
    fallback: i32,
    name: usize,
    wide: bool,
    show: impl FnOnce(&TaskConfig) -> Result<(i32, bool), u32>,
) -> Result<i32, u32> {
    let id = suppression_id(name, wide)?;
    if suppressed(&id) {
        return Ok(fallback);
    }
    let body = to_wide_z(&text(body, wide, MAX_MESSAGE_BYTES)?);
    let title = if title == 0 {
        to_wide_z("Error!")
    } else {
        to_wide_z(&text(title, wide, MAX_MESSAGE_BYTES)?)
    };
    let checkbox = to_wide_z("Don't show me this message again");
    let config = task_config(
        owner,
        title.as_ptr(),
        body.as_ptr(),
        checkbox.as_ptr(),
        style,
    )?;
    let (button, checked) = show(&config)?;
    if checked {
        suppress(&id);
    }
    Ok(button)
}

fn fail_check(error: u32) -> i32 {
    crate::teb::set_last_error(error);
    -1
}

pub unsafe extern "win64" fn SHMessageBoxCheckA(
    owner: HWND,
    body: LPCSTR,
    title: LPCSTR,
    style: u32,
    fallback: i32,
    name: LPCSTR,
) -> i32 {
    check_box(
        owner,
        body as usize,
        title as usize,
        style,
        fallback,
        name as usize,
        false,
        |config| show_task(config),
    )
    .unwrap_or_else(fail_check)
}

pub unsafe extern "win64" fn SHMessageBoxCheckW(
    owner: HWND,
    body: LPCWSTR,
    title: LPCWSTR,
    style: u32,
    fallback: i32,
    name: LPCWSTR,
) -> i32 {
    check_box(
        owner,
        body as usize,
        title as usize,
        style,
        fallback,
        name as usize,
        true,
        |config| show_task(config),
    )
    .unwrap_or_else(fail_check)
}

// The ordinal-only Ex variants take an application dialog resource and a
// DLGPROC. DialogBoxParamW runs synchronously and sends the init parameter
// back on the creating thread. Keep the metadata off guest-writable DWLP_USER
// and never hold a RefCell borrow across guest callbacks or nested dialogs.
enum ModalKind {
    Check(Vec<u16>),
    Shell,
}

struct Modal {
    token: isize,
    callback: usize,
    init: isize,
    kind: ModalKind,
    hwnd: std::cell::Cell<usize>,
}

thread_local! {
    static MODALS: std::cell::RefCell<Vec<std::rc::Rc<Modal>>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

struct ModalGuard;

impl Drop for ModalGuard {
    fn drop(&mut self) {
        MODALS.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

fn with_modal(
    name: Vec<u16>,
    callback: usize,
    init: isize,
    run: impl FnOnce(usize, isize) -> isize,
) -> isize {
    run_modal(ModalKind::Check(name), callback, init, run)
}

fn run_modal(
    kind: ModalKind,
    callback: usize,
    init: isize,
    run: impl FnOnce(usize, isize) -> isize,
) -> isize {
    // A message hook can inspect WM_INITDIALOG. Use a stack index as the
    // private token so it cannot disclose a pointer into runtime state.
    let token = MODALS.with(|stack| stack.borrow().len() as isize + 1);
    let ctx = std::rc::Rc::new(Modal {
        token,
        callback,
        init,
        kind,
        hwnd: std::cell::Cell::new(0),
    });
    MODALS.with(|stack| stack.borrow_mut().push(ctx));
    let _guard = ModalGuard;
    let thunk = crate::user32::register_typed_host_wndproc(modal_proc);
    run(thunk, token)
}

unsafe extern "win64" fn modal_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use crate::user32::{dialog, wm};
    const IDC_ERR_DONT_SHOW: i32 = 0x1202; // Wine shlwapi/resource.h
    if hwnd.is_null() || !ui::can_invoke_guest_hooks_on_this_thread() {
        return 0;
    }
    let current = MODALS.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|ctx| {
                if msg == wm::INITDIALOG {
                    ctx.hwnd.get() == 0 && ctx.token == lparam
                } else {
                    ctx.hwnd.get() == hwnd as usize
                }
            })
            .cloned()
    });
    let Some(ctx) = current else { return 0 };
    let ModalKind::Check(name) = &ctx.kind else {
        return shell_dialog_proc(&ctx, hwnd, msg, wparam, lparam);
    };
    let call = |wp, lp| {
        if ctx.callback == 0 {
            0
        } else {
            crate::user32::dispatch_wndproc(ctx.callback, hwnd, msg, wp, lp)
        }
    };
    if msg == wm::INITDIALOG {
        ctx.hwnd.set(hwnd as usize);
        return if ctx.callback == 0 {
            1
        } else {
            call(wparam, ctx.init)
        };
    }
    if msg == wm::COMMAND {
        // Wine's custom dialog procedure normalizes IDYES/IDNO to IDOK/IDCANCEL.
        let id = match wparam as u16 {
            1 | 6 => 1,
            2 | 7 => 2,
            _ => return call(wparam, lparam),
        };
        let normalized = (wparam & 0xffff_0000) | id;
        if dialog::IsDlgButtonChecked(hwnd, IDC_ERR_DONT_SHOW) != 0 {
            suppress(name);
        }
        if call(normalized, lparam) == 0 {
            dialog::EndDialog(hwnd, normalized as isize);
        }
        return 1;
    }
    if msg == wm::NCDESTROY {
        ctx.hwnd.set(0);
    }
    call(wparam, lparam)
}

// ReactOS dll/win32/shlwapi/utils.cpp, Copyright 2023–24 Katayama
// Hirofumi MZ (LGPL-2.0-or-later). SHDIALOGPROC has an extra context
// argument. A typed WNDPROC thunk cannot be called through that ABI.
unsafe fn shell_dialog_proc(
    context: &Modal,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    mut lparam: LPARAM,
) -> LRESULT {
    use crate::user32::{dialog, message, wm};
    if msg == wm::INITDIALOG {
        context.hwnd.set(hwnd as usize);
        lparam = context.init;
    } else if msg == wm::NCDESTROY {
        context.hwnd.set(0);
    }
    if context.callback != 0
        && crate::has_guest_dispatcher()
        && crate::user32::is_validated_guest_wndproc_target(context.callback)
    {
        let result = crate::call_guest8(
            context.callback,
            context.init as u64,
            hwnd as u64,
            msg as u64,
            wparam as u64,
            lparam as u64,
            0,
            0,
            0,
        ) as LRESULT;
        if result != 0 {
            return result;
        }
    }
    match msg {
        wm::INITDIALOG => 1,
        wm::COMMAND if wparam as u16 != 9 => {
            let id = wparam as u16;
            let button = dialog::GetDlgItem(hwnd, i32::from(id));
            if !button.is_null() && message::SendMessageA(button, 0x87, 0, 0) & 0x30 != 0 {
                dialog::EndDialog(hwnd, id as isize);
                return 1;
            }
            0
        }
        _ => 0,
    }
}

pub(super) unsafe extern "win64" fn SHDialogBox(
    instance: HINSTANCE,
    template: LPCSTR,
    owner: HWND,
    callback: usize,
    context: LPVOID,
) -> isize {
    if !ui::can_invoke_guest_hooks_on_this_thread()
        || (callback != 0
            && (!crate::has_guest_dispatcher()
                || !crate::user32::is_validated_guest_wndproc_target(callback)))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if template as usize > 0xffff && text(template as usize, false, 260).is_err() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    run_modal(
        ModalKind::Shell,
        callback,
        context as isize,
        |thunk, token| {
            crate::user32::dialog::DialogBoxParamA(instance, template, owner, thunk, token)
        },
    )
}

// SHLWAPI resources 283 and 284. A titled owner supplies its own caption.
// Builtin images need not carry localized string-table resources.
unsafe fn restricted_text(owner: HWND) -> (Vec<u16>, Vec<u16>) {
    let prior = crate::teb::last_error();
    let instance = crate::kernel32::module::GetModuleHandleW(to_wide_z("shlwapi.dll").as_ptr());
    let localized = |id| {
        if instance.is_null() {
            None
        } else {
            resource(instance, id).ok()
        }
    };
    let body = localized(283).unwrap_or_else(|| String::from(
        "This operation has been cancelled due to restrictions in effect on this computer. Please contact your system administrator.",
    ));
    let title = if owner.is_null() {
        localized(284).unwrap_or_else(|| String::from("Restrictions"))
    } else {
        caption(instance, owner, 0, true).unwrap_or_default()
    };
    crate::teb::set_last_error(prior);
    (to_wide_z(&body), to_wide_z(&title))
}

pub(super) unsafe extern "win64" fn SHRestrictedMessageBox(owner: HWND) -> i32 {
    let (text, caption) = restricted_text(owner);
    ui::MessageBoxW(owner, text.as_ptr(), caption.as_ptr(), 0x10)
}

unsafe fn check_ex(
    owner: HWND,
    instance: HINSTANCE,
    template: usize,
    callback: usize,
    param: isize,
    fallback: isize,
    name: usize,
    wide: bool,
) -> Result<isize, u32> {
    let name = suppression_id(name, wide)?;
    if suppressed(&name) {
        return Ok(fallback);
    }
    // Even with no guest callback, modal_proc must run on a Win32 thread
    // to process WM_COMMAND and close the dialog. Reject an ineligible
    // thread before DialogBoxParamW disables the owner or starts its loop.
    if !ui::can_invoke_guest_hooks_on_this_thread()
        || (callback != 0
            && (callback == crate::user32::register_typed_host_wndproc(modal_proc)
                || !crate::user32::dialog::valid_dialog_proc(callback)))
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let storage;
    let resource = if template <= 0xffff {
        template as LPCWSTR
    } else {
        storage = to_wide_z(&text(template, wide, 260)?);
        storage.as_ptr()
    };
    Ok(with_modal(name, callback, param, |thunk, token| {
        crate::user32::dialog::DialogBoxParamW(instance, resource, owner, thunk, token)
    }))
}

pub(super) unsafe extern "win64" fn SHMessageBoxCheckExA(
    owner: HWND,
    instance: HINSTANCE,
    template: LPCSTR,
    callback: usize,
    param: isize,
    fallback: isize,
    name: LPCSTR,
) -> isize {
    check_ex(
        owner,
        instance,
        template as usize,
        callback,
        param,
        fallback,
        name as usize,
        false,
    )
    .unwrap_or_else(|err| fail_check(err) as isize)
}

pub(super) unsafe extern "win64" fn SHMessageBoxCheckExW(
    owner: HWND,
    instance: HINSTANCE,
    template: LPCWSTR,
    callback: usize,
    param: isize,
    fallback: isize,
    name: LPCWSTR,
) -> isize {
    check_ex(
        owner,
        instance,
        template as usize,
        callback,
        param,
        fallback,
        name as usize,
        true,
    )
    .unwrap_or_else(|err| fail_check(err) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::wm;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn shell_message_box_routes_include_the_forwarding_ordinals() {
        for (name, slot, address) in [
            ("ShellMessageBoxA", 183, ShellMessageBoxA as *const ()),
            ("ShellMessageBoxW", 182, ShellMessageBoxW as *const ()),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(address));
            assert_eq!(crate::lookup("shell32.dll", name), Some(address));
            assert_eq!(crate::lookup_ordinal("shell32.dll", slot), Some(address));
        }
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 388),
            Some(ShellMessageBoxW as *const ())
        );
        for (name, slot, address) in [
            ("SHMessageBoxCheckA", 185, SHMessageBoxCheckA as *const ()),
            ("SHMessageBoxCheckW", 191, SHMessageBoxCheckW as *const ()),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), Some(address));
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", slot), Some(address));
        }
        for (name, slot, address) in [
            (
                "SHMessageBoxCheckExA",
                291,
                SHMessageBoxCheckExA as *const (),
            ),
            (
                "SHMessageBoxCheckExW",
                292,
                SHMessageBoxCheckExW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shlwapi.dll", name), None);
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", slot), Some(address));
        }
        unsafe {
            // These invalid calls fail before the display path is reachable.
            let check: unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, i32, LPCWSTR) -> i32 =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 191).unwrap());
            assert_eq!(check(null_mut(), null(), null(), u32::MAX, 22, null()), -1);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn numbered_inserts_use_only_referenced_unaligned_slots_and_handle_escapes() {
        unsafe {
            let fmt = to_wide_z("%2!d!:%1 %% %9!08X! %1%n%3!hs!%0%99!s!");
            let name = to_wide_z("東京");
            let mut odd_name = [0u8; 8];
            let odd = odd_name.as_mut_ptr().add(1).cast::<u16>();
            for (i, ch) in name.iter().copied().enumerate() {
                odd.add(i).write_unaligned(ch);
            }
            let mut stack = [0xcc; 8 * 14 + 2];
            let slots = stack.as_mut_ptr().add(1).cast::<u64>();
            for (i, value) in [
                0,
                0,
                fmt.as_ptr() as u64,
                0,
                0xabcd_1234_0000_0034,
                odd as u64,
                0x9999_5555_ffff_fffd,
                b"done\0".as_ptr() as u64,
            ]
            .into_iter()
            .enumerate()
            {
                slots.add(i).write_unaligned(value);
            }
            slots.add(13).write_unaligned(0x8888_1234_0000_00af);
            let dialog = prepare_dialog(slots, 14, true).unwrap();
            assert_eq!(dialog.body, "-3:東京 % 000000AF 東京\r\ndone");
            assert_eq!(dialog.title, "");
            assert_eq!(dialog.style, 0x34);
            assert_eq!(
                prepare_dialog(slots, 13, true).err(),
                Some(err::ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                prepare_dialog(slots, 4, true).err(),
                Some(err::ERROR_INVALID_PARAMETER)
            );
            assert_eq!((stack[0], stack[113]), (0xcc, 0xcc));
            let slots = [name.as_ptr() as u64, (-9_000_000_000i64) as u64];
            assert_eq!(
                format_text("%1!ls!%t%2!I64d!", false, slots.as_ptr(), 2).unwrap(),
                "東京\t-9000000000"
            );
            assert_eq!(
                format_text("ready%% %0%9", false, null(), 0).unwrap(),
                "ready% "
            );
            assert_eq!(format_text("%0", true, null(), 0).unwrap(), "");
        }
    }

    #[test]
    fn format_message_preserves_va_list_stars_and_never_reexpands_inserted_strings() {
        unsafe {
            let args = [5, 3, 1, 4, 2];
            assert_eq!(
                format_text("%1!*.*u!,%1!*.*u!", true, args.as_ptr(), args.len()).unwrap(),
                "  001, 0002"
            );
            let args = [5, 3, 1, 6, 4, 2];
            assert_eq!(
                format_text("%1!*.*u!,%3!*.*u!", false, args.as_ptr(), args.len()).unwrap(),
                "  001,  0002"
            );
            let literal = to_wide_z("%9%0");
            let args = [7, literal.as_ptr() as u64];
            assert_eq!(
                format_text("%1!*s!", true, args.as_ptr(), args.len()).unwrap(),
                "   %9%0"
            );
            assert_eq!(
                format_text("%1!*ls!", false, args.as_ptr(), args.len()).unwrap(),
                "   %9%0"
            );
            assert_eq!(
                format_text("%1\n\r\n\r%r%n%t", true, &0, 1).unwrap(),
                "(null)\r\n\r\n\r\n\r\r\n\t"
            );
            assert_eq!(
                format_text("bad%", true, null(), 0),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            let huge = to_wide_z(&"x".repeat(16384));
            let arg = huge.as_ptr() as u64;
            assert_eq!(
                format_text("%1%1", true, &arg, 1),
                Err(err::ERROR_INSUFFICIENT_BUFFER)
            );
            let excessive = [i32::MAX as u64, 9];
            assert_eq!(
                format_text("%1!*d!", true, excessive.as_ptr(), excessive.len()),
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
    }

    #[test]
    fn malformed_inserts_cannot_consume_the_next_slot_or_write_through_a_pointer() {
        unsafe {
            let value = 5u64;
            assert!(matches!(
                prepare_dialog(1usize as *const u64, FIXED, true),
                Err(err::ERROR_NOACCESS)
            ));
            let slot = crate::heap::alloc(8, true).cast::<u64>();
            assert!(!slot.is_null());
            assert_eq!(
                format_text("%2!u!", false, slot, 2),
                Err(err::ERROR_NOACCESS)
            );
            slot.write_unaligned(u64::MAX);
            assert_eq!(text(slot as usize, true, 100), Err(err::ERROR_NOACCESS));
            assert_eq!(text(slot as usize, false, 100), Err(err::ERROR_NOACCESS));
            assert!(crate::heap::free(slot.cast()));
            for fmt in [
                "%2",
                "%1!s",
                "%1!n!",
                "%1!*d!",
                "%1!99999999x!",
                "%1!f!",
                "%1!%s!",
            ] {
                assert_eq!(
                    format_text(fmt, true, &value, 1),
                    Err(err::ERROR_INVALID_PARAMETER),
                    "{fmt}"
                );
            }
            assert_eq!(
                format_text("%1", true, &value, 1),
                Err(err::ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                format_text("%99!u!", true, [99u64; 99].as_ptr(), 99).unwrap(),
                "99"
            );
        }
    }

    #[test]
    fn resource_text_and_title_stop_at_their_own_length_prefixes() {
        // Minimal mapped PE32+ with one RT_STRING block, including consecutive
        // non-empty entries that have no NUL separator.
        let mut image = vec![0u8; 0x3000];
        let section = 0x98 + 240;
        image[section..section + 5].copy_from_slice(b".rsrc");
        for (offset, word) in [
            (0, 0x5a4du32),
            (0x3c, 0x80),
            (0x80, 0x4550),
            (0x84, 0x0001_8664), // AMD64 with one section
            (0x94, 0x2022_00f0), // 240-byte optional header, executable large-address DLL
            (0x98, 0x20b),
            (0x98 + 32, 0x1000), // section alignment
            (0x98 + 36, 0x200),  // file alignment
            (0x98 + 56, 0x3000), // mapped image size
            (0x98 + 60, 0x200),  // header size
            (0x98 + 108, 16),
            (0x98 + 128, 0x1000),
            (0x98 + 132, 0x2000),
            (section + 8, 0x2000),       // virtual size
            (section + 12, 0x1000),      // RVA
            (section + 16, 0x2000),      // raw size
            (section + 20, 0x200),       // file offset
            (section + 36, 0x4000_0040), // initialized read-only data
            (0x100c, 1 << 16),
            (0x1010, 6),
            (0x1014, 0x8000_0020),
            (0x102c, 1 << 16),
            (0x1030, 1),
            (0x1034, 0x8000_0040),
            (0x104c, 1 << 16),
            (0x1050, 0x409),
            (0x1054, 0x60),
            (0x1060, 0x1080),
        ] {
            image[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        let mut at = 0x1080;
        let mut block = [""; 16];
        block[1] = "Item %1!u!";
        block[2] = "Résumé";
        block[3] = "other";
        for line in block {
            for unit in
                std::iter::once(line.encode_utf16().count() as u16).chain(line.encode_utf16())
            {
                image[at..at + 2].copy_from_slice(&unit.to_le_bytes());
                at += 2;
            }
        }
        image[0x1064..0x1068].copy_from_slice(&((at - 0x1080) as u32).to_le_bytes());
        unsafe {
            let slots = [image.as_ptr() as u64, 0, 1, 2, 4, 27];
            for wide in [true, false] {
                let dialog = prepare_dialog(slots.as_ptr(), slots.len(), wide).unwrap();
                assert_eq!(dialog.body, "Item 27");
                assert_eq!(dialog.title, "Résumé");
            }
            assert_eq!(
                resource(image.as_mut_ptr().cast(), 33),
                Err(err::ERROR_RESOURCE_NAME_NOT_FOUND)
            );
        }
    }

    #[test]
    fn suppression_saves_a_boolean_and_respects_each_callers_default() {
        let id = to_wide_z("{699c3cbe-2665-4b38-b804-ae36fe34820d}");
        let name = id.as_ptr() as usize;
        let body = to_wide_z("Continue?");
        unsafe {
            let key = to_wide_z(SUPPRESS_KEY);
            let cleanup = || crate::misc::shcore::SHDeleteValueW(HKCU, key.as_ptr(), id.as_ptr());
            cleanup();
            assert!(!suppressed(&id));
            let first = check_box(
                null_mut(),
                body.as_ptr() as usize,
                0,
                0x14,
                7,
                name,
                true,
                |cfg| {
                    let (buttons, icon, flags) = (cfg.buttons, cfg.icon, cfg.flags);
                    assert_eq!((buttons, icon, flags), (6, 0xfffe, 8));
                    assert_eq!(crate::strings::from_wide(cfg.title), "Error!");
                    assert_eq!(crate::strings::from_wide(cfg.content), "Continue?");
                    assert!(!crate::strings::from_wide(cfg.verification).is_empty());
                    Ok((6, true))
                },
            );
            assert_eq!(first, Ok(6));
            assert!(suppressed(&id));
            let ascii = b"{699c3cbe-2665-4b38-b804-ae36fe34820d}\0";
            let second = check_box(
                null_mut(),
                0,
                0,
                4,
                7,
                ascii.as_ptr() as usize,
                false,
                |_| panic!("suppressed dialog entered display path"),
            );
            assert_eq!(second, Ok(7));
            assert_eq!(
                SHMessageBoxCheckExW(null_mut(), null_mut(), null(), 0, 0, -42, id.as_ptr()),
                -42
            );
            assert_eq!(
                SHMessageBoxCheckExA(
                    null_mut(),
                    null_mut(),
                    null(),
                    0,
                    0,
                    0x1_2345_6789,
                    ascii.as_ptr()
                ),
                0x1_2345_6789
            );
            assert_eq!(cleanup(), 0);
            assert!(!suppressed(&id));
            let failure = check_box(
                null_mut(),
                body.as_ptr() as usize,
                0,
                0,
                1,
                name,
                true,
                |_| Err(1459),
            );
            assert_eq!(failure, Err(1459));
            assert!(!suppressed(&id));
            assert!(task_config(null_mut(), null(), null(), null(), 2).is_err());
            assert!(suppression_id(to_wide_z(&"z".repeat(256)).as_ptr() as usize, true).is_err());
        }
    }

    static LAST_COMMAND: AtomicU64 = AtomicU64::new(0);

    unsafe extern "win64" fn observe_dialog(
        _hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        match msg {
            wm::COMMAND => {
                LAST_COMMAND.store(wp as u64, Ordering::SeqCst);
                1
            }
            wm::INITDIALOG => lp,
            _ => wp as isize,
        }
    }

    #[test]
    fn shell_dialog_checks_the_extra_argument_abi_and_modal_tokens() {
        use crate::user32::wm;
        let wrong_abi = crate::user32::register_typed_host_wndproc(observe_dialog);
        let result = unsafe {
            SHDialogBox(
                null_mut(),
                1usize as LPCSTR,
                null_mut(),
                wrong_abi,
                null_mut(),
            )
        };
        assert_eq!(result, -1);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        let seen = run_modal(ModalKind::Shell, 0, 0x1234, |proc, token| unsafe {
            let hwnd = 0x7a71usize as HWND;
            let send = |msg, w, l| crate::user32::dispatch_wndproc(proc, hwnd, msg, w, l);
            assert_eq!(send(wm::INITDIALOG, 0, token + 1), 0);
            assert_eq!(send(wm::INITDIALOG, 0, token), 1);
            assert_eq!(send(wm::COMMAND, 9, 0), 0);
            assert_eq!(send(wm::NCDESTROY, 0, 0), 0);
            send(wm::USER, 0, 0)
        });
        assert_eq!(seen, 0);
        assert!(MODALS.with(|stack| stack.borrow().is_empty()));
        unsafe {
            let (text, title) = restricted_text(null_mut());
            assert_eq!(crate::strings::from_wide(title.as_ptr()), "Restrictions");
            assert!(crate::strings::from_wide(text.as_ptr()).contains("administrator"));
        }
    }

    #[test]
    fn custom_dialog_bridge_forwards_parameters_and_isolates_nested_modal_calls() {
        let id = to_wide_z("ExInvalidCallback-b7334de1");
        for bad in [1, crate::user32::register_typed_host_wndproc(modal_proc)] {
            assert_eq!(
                unsafe {
                    check_ex(
                        null_mut(),
                        null_mut(),
                        1,
                        bad,
                        0,
                        0,
                        id.as_ptr() as usize,
                        true,
                    )
                },
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
        let callback = crate::user32::register_typed_host_wndproc(observe_dialog);
        let init = 0x1234_ffff_abcd_1111isize;
        let dispatch = |thunk: usize, hwnd: usize, msg: u32, wp, lp: isize| unsafe {
            crate::user32::dispatch_wndproc(thunk, hwnd as HWND, msg, wp, lp)
        };
        let result = with_modal(to_wide_z("outer"), callback, init, |thunk, token| {
            assert_eq!(dispatch(thunk, 0x7771, wm::INITDIALOG, 12, token), init);
            assert_eq!(dispatch(thunk, 0x7772, wm::INITDIALOG, 0, token), 0);
            with_modal(to_wide_z("inner"), 0, 1, |nested, key| {
                assert_ne!(key, token);
                assert_eq!(dispatch(nested, 0x7772, wm::INITDIALOG, 3, key), 1);
                assert_eq!(dispatch(nested, 0x7772, wm::USER, 4, 0), 0);
                assert_eq!(dispatch(nested, 0x7771, wm::USER, 5, 0), 5);
                0
            });
            assert_eq!(dispatch(thunk, 0x7771, wm::COMMAND, 0x1234_0006, 0), 1);
            assert_eq!(LAST_COMMAND.load(Ordering::SeqCst), 0x1234_0001);
            assert_eq!(dispatch(thunk, 0x7771, wm::COMMAND, 7, 0), 1);
            assert_eq!(LAST_COMMAND.load(Ordering::SeqCst), 2);
            assert_eq!(dispatch(thunk, 0x7771, wm::NCDESTROY, 0, 0), 0);
            assert_eq!(dispatch(thunk, 0x7771, wm::USER, 9, 0), 0);
            -10
        });
        assert_eq!(result, -10);
        assert!(MODALS.with(|stack| stack.borrow().is_empty()));
    }
}
