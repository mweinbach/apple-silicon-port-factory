//! Noninteractive decisions for the default queue callback. Adapted from
//! Wine 12.0-rc2 dlls/setupapi/queue.c and its tests/misc.c.
//! Copyright 2002 Alexandre Julliard for CodeWeavers, 2007 James Hawkins
//! and Hans Leidekker. Alternate progress messages follow Microsoft Learn's
//! SetupInitDefaultQueueCallbackEx.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::setupapi::cfgmgr::copy_units;
use crate::user32::message::SendMessageW;
use std::sync::LazyLock;

const SPQC: u32 = 0x4351_5053;

// Some callers inspect this Win64 layout directly. Keep the context alive
// until termination, and never use a guest address as an unchecked pointer.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Context {
    magic: u32,
    padding: u32,
    owner: usize,
    reserved: [u64; 9],
    progress: usize,
    message: u32,
    padding2: u32,
    tail: [u64; 5],
}

const _: () = {
    assert!(std::mem::size_of::<Context>() == 144);
    assert!(std::mem::offset_of!(Context, progress) == 88);
    assert!(std::mem::offset_of!(Context, message) == 96);
};
static CONTEXTS: LazyLock<Mutex<HashMap<usize, Box<Context>>>> = LazyLock::new(Default::default);

pub unsafe extern "win64" fn SetupInitDefaultQueueCallback(owner: HWND) -> LPVOID {
    SetupInitDefaultQueueCallbackEx(owner, NULL, 0, 0, NULL)
}

pub unsafe extern "win64" fn SetupInitDefaultQueueCallbackEx(
    owner: HWND,
    progress: HWND,
    message: u32,
    _reserved1: u32,
    _reserved2: LPVOID,
) -> LPVOID {
    let mut context = Box::new(Context {
        magic: SPQC,
        owner: owner as usize,
        progress: progress as usize,
        message,
        ..Context::default()
    });
    let pointer = std::ptr::from_mut(&mut *context);
    let mut guard = CONTEXTS.lock().unwrap();
    if guard.try_reserve(1).is_err() {
        return NULL;
    }
    guard.insert(pointer as usize, context);
    pointer.cast()
}

pub unsafe extern "win64" fn SetupTermDefaultQueueCallback(context: LPVOID) {
    if !context.is_null()
        && CONTEXTS
            .lock()
            .unwrap()
            .remove(&(context as usize))
            .is_none()
    {
        set_err(ERROR_INVALID_HANDLE);
    }
}

unsafe fn need_media<T: Unit + PartialEq>(media: usize, out: usize) -> Result<u32, u32> {
    if media == 0 || out == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // SOURCE_MEDIA.SourcePath is the fourth pointer in both Win64 layouts.
    let path = (media as *const *const T).add(3).read_unaligned();
    if path.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut buffer = [T::default(); 260];
    for index in 0..buffer.len() {
        buffer[index] = path.add(index).read_unaligned();
        if buffer[index] == T::default() {
            copy_units(out as *mut T, &buffer[..=index]);
            return Ok(FILEOP_DOIT);
        }
    }
    Err(err::ERROR_INSUFFICIENT_BUFFER)
}

fn notify_progress(
    context: &Context,
    notification: u32,
    first: usize,
    second: usize,
    send: impl FnOnce(HWND, u32, usize, isize),
) {
    if context.progress != 0 && context.progress != INVALID_HANDLE_VALUE as usize {
        let window = context.progress as HWND;
        if notification == STARTSUBQUEUE && first == FILEOP_COPY as usize {
            let mut count = second as u32;
            send(
                window,
                context.message,
                0,
                std::ptr::from_mut(&mut count) as isize,
            );
        } else if notification == ENDCOPY {
            send(window, context.message, 1, 0);
        }
    }
}

unsafe fn decide<T: Unit + PartialEq>(
    pointer: LPVOID,
    notification: u32,
    first: usize,
    second: usize,
) -> u32 {
    // SendMessage may run application code and terminate this context.
    let context = CONTEXTS
        .lock()
        .unwrap()
        .get(&(pointer as usize))
        .map(|c| **c);
    let Some(context) = context.filter(|c| c.magic == SPQC) else {
        set_err(ERROR_INVALID_HANDLE);
        return FILEOP_ABORT;
    };
    notify_progress(
        &context,
        notification,
        first,
        second,
        |window, message, wparam, lparam| {
            SendMessageW(window, message, wparam, lparam);
        },
    );
    match notification {
        STARTQUEUE | STARTSUBQUEUE | STARTDELETE | STARTRENAME | STARTCOPY => FILEOP_DOIT,
        ENDQUEUE | ENDSUBQUEUE | ENDDELETE | ENDRENAME | ENDCOPY => 0,
        DELETEERROR | RENAMEERROR | COPYERROR => FILEOP_SKIP,
        NEEDMEDIA => match need_media::<T>(first, second) {
            Ok(action) => action,
            Err(code) => {
                set_err(code);
                FILEOP_ABORT
            }
        },
        // Never consent to replacing an existing, newer, or
        // language-mismatched target on the user's behalf.
        _ => 0,
    }
}

pub unsafe extern "win64" fn SetupDefaultQueueCallbackA(
    context: LPVOID,
    notification: u32,
    first: usize,
    second: usize,
) -> u32 {
    decide::<u8>(context, notification, first, second)
}
pub use self::SetupDefaultQueueCallbackA as SetupDefaultQueueCallback;

pub unsafe extern "win64" fn SetupDefaultQueueCallbackW(
    context: LPVOID,
    notification: u32,
    first: usize,
    second: usize,
) -> u32 {
    decide::<u16>(context, notification, first, second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};

    #[test]
    fn default_context_preserves_progress_and_rejects_stale_handles() {
        unsafe {
            let owner = 0x123usize as HWND;
            let progress = 0x456usize as HWND;
            let ctx = SetupInitDefaultQueueCallbackEx(owner, progress, 0x400, 0, NULL);
            assert!(!ctx.is_null());
            let seen = ctx.cast::<Context>().read_unaligned();
            assert_eq!(seen.magic, SPQC);
            assert_eq!(seen.owner, owner as usize);
            assert_eq!(seen.progress, progress as usize);
            assert_eq!(seen.message, 0x400);
            let mut received = Vec::new();
            for (event, kind) in [(STARTSUBQUEUE, 1), (STARTSUBQUEUE, 0), (ENDCOPY, 0)] {
                notify_progress(&seen, event, kind, 42, |window, message, action, arg| {
                    assert_eq!((window, message), (progress, 0x400));
                    let value = if arg == 0 {
                        0
                    } else {
                        (arg as *const u32).read_unaligned()
                    };
                    received.push((action, value));
                });
            }
            assert_eq!(received, [(0, 42), (1, 0)]);
            SetupTermDefaultQueueCallback(ctx);
            assert_eq!(
                SetupDefaultQueueCallbackW(ctx, STARTQUEUE, 0, 0),
                FILEOP_ABORT
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            let ordinary = SetupInitDefaultQueueCallback(owner);
            let blank = ordinary.cast::<Context>().read_unaligned();
            assert_eq!(
                (blank.owner, blank.progress, blank.message),
                (owner as usize, 0, 0)
            );
            for event in [
                STARTQUEUE,
                STARTSUBQUEUE,
                STARTCOPY,
                STARTDELETE,
                STARTRENAME,
            ] {
                assert_eq!(
                    SetupDefaultQueueCallbackA(ordinary, event, 0, 0),
                    FILEOP_DOIT
                );
            }
            for event in [DELETEERROR, RENAMEERROR, COPYERROR] {
                assert_eq!(
                    SetupDefaultQueueCallbackW(ordinary, event, 0, 0),
                    FILEOP_SKIP
                );
            }
            SetupTermDefaultQueueCallback(ordinary);
        }
    }

    #[test]
    fn default_needmedia_echoes_a_bounded_unaligned_source_path() {
        unsafe {
            let ctx = SetupInitDefaultQueueCallbackEx(NULL, INVALID_HANDLE_VALUE, 0, 0, NULL);
            let mut media = [0u8; 49];
            let arg = media.as_mut_ptr().add(1) as usize;
            let field = media.as_mut_ptr().add(25).cast::<usize>();
            let mut output = [0xcdu8; 522];
            let out = output.as_mut_ptr().add(1);
            field.write_unaligned(b"Q:\\source\0".as_ptr() as usize);
            assert_eq!(
                SetupDefaultQueueCallbackA(ctx, NEEDMEDIA, arg, out as usize),
                FILEOP_DOIT
            );
            assert_eq!(from_ansi(out), r"Q:\source");
            let wide = to_wide_z(r"Q:\source\é");
            field.write_unaligned(wide.as_ptr() as usize);
            assert_eq!(
                SetupDefaultQueueCallbackW(ctx, NEEDMEDIA, arg, out as usize),
                FILEOP_DOIT
            );
            assert_eq!(from_wide(out.cast()), r"Q:\source\é");
            let long = [b'a'; 260];
            field.write_unaligned(long.as_ptr() as usize);
            let snapshot = output;
            assert_eq!(
                SetupDefaultQueueCallbackA(ctx, NEEDMEDIA, arg, out as usize),
                FILEOP_ABORT
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(snapshot, output);
            assert_eq!(
                SetupDefaultQueueCallbackW(ctx, NEEDMEDIA, 0, out as usize),
                FILEOP_ABORT
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            SetupTermDefaultQueueCallback(ctx);
        }
    }

    #[test]
    fn queue_callback_bindings_keep_pointer_sized_parameters() {
        let dispatch: unsafe extern "win64" fn(LPVOID, u32, usize, usize) -> u32 =
            SetupDefaultQueueCallbackW;
        for (name, expected) in [
            (
                "SetupInitDefaultQueueCallback",
                SetupInitDefaultQueueCallback as *const (),
            ),
            (
                "SetupInitDefaultQueueCallbackEx",
                SetupInitDefaultQueueCallbackEx as *const (),
            ),
            (
                "SetupTermDefaultQueueCallback",
                SetupTermDefaultQueueCallback as *const (),
            ),
            (
                "SetupDefaultQueueCallback",
                SetupDefaultQueueCallback as *const (),
            ),
            (
                "SetupDefaultQueueCallbackA",
                SetupDefaultQueueCallbackA as *const (),
            ),
            ("SetupDefaultQueueCallbackW", dispatch as *const ()),
        ] {
            assert_eq!(
                crate::lookup("setupapi.dll", name),
                Some(expected),
                "{name}"
            );
        }
    }
}
