//! PHNT ntuser.h, queue IOCP and CoreMessaging LOGICAL syscalls.
//! Each returned handle references the calling queue's port independently.
//! Only guest current-thread DispatcherQueue notifications are managed here.
use crate::handles;
use crate::kernel32::file::IoCompletionPort;
use crate::misc::coremessaging::{dispatcher_completion, CompletionAction};
use crate::types::{HANDLE, HWND};
use crate::user32::{message, window};
use std::ptr::null_mut;
use std::sync::Arc;

pub unsafe extern "win64" fn NtUserInitThreadCoreMessagingIocp(hwnd: HWND) -> HANDLE {
    if !hwnd.is_null() {
        return super::min68::attach_window(hwnd, &mut 0, 1);
    }
    let queue = message::current_queue();
    let port = queue
        .dispatcher_port
        .get_or_init(|| Arc::new(IoCompletionPort::named(None)));
    dispatcher_completion(CompletionAction::Attach);
    handles::insert(port.clone())
}

pub unsafe extern "win64" fn NtUserGetQueueIocp() -> HANDLE {
    let queue = message::current_queue();
    match queue.dispatcher_port.get() {
        Some(port) => handles::insert(port.clone()),
        None => null_mut(),
    }
}

pub unsafe extern "win64" fn NtUserRemoveQueueCompletion() -> u32 {
    dispatcher_completion(CompletionAction::Remove) as u32
}

pub unsafe extern "win64" fn NtUserCancelQueueEventCompletionPacket() -> u32 {
    dispatcher_completion(CompletionAction::Cancel) as u32
}

pub unsafe extern "win64" fn NtUserReassociateQueueEventCompletionPacket() -> u32 {
    dispatcher_completion(CompletionAction::Rearm) as u32
}

pub unsafe extern "win64" fn NtUserDrainThreadCoreMessagingCompletions() -> u32 {
    dispatcher_completion(CompletionAction::Drain) as u32
}

pub unsafe extern "win64" fn NtUserDrainThreadCoreMessagingCompletions2(hwnd: HWND) -> u32 {
    let Some(win) = window::get(hwnd as usize) else { return 0 };
    if win.tid != crate::teb::thread_id() || win.data().destroying {
        return 0;
    }
    let registered = message::current_queue().dispatcher_windows.lock()
        .unwrap_or_else(|e| e.into_inner()).iter().any(|w| w.as_ptr() == Arc::as_ptr(&win));
    (registered && dispatcher_completion(CompletionAction::Drain)) as u32
}
