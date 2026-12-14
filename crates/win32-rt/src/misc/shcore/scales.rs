//! Scale-change registrations. Signatures and SCF bits are from
//! ShellScalingApi.h. The shell uses the runtime's primary monitor for
//! DEVICE_PRIMARY and DEVICE_IMMERSIVE, as does GetScaleFactorForDevice.

use crate::handles::{self, Event};
use crate::misc::shell32::accessible;
use crate::types::*;
use crate::user32::{message, tick_ms, window, MSG};
use std::sync::{Arc, Mutex, Weak};

const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;
const INVALID_WINDOW: HRESULT = 0x8007_0578u32 as HRESULT;
const SCF_SCALE: usize = 1;
const SCF_PHYSICAL: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Monitor {
    id: u32,
    size: (i32, i32),
    dpi: u32,
    scale: i32,
    primary: bool,
}

fn snapshot() -> Vec<Monitor> {
    let mut items = crate::user32::monitor::guest_monitors(false)
        .into_iter()
        .map(|m| Monitor {
            id: m.id,
            size: (m.rect.width(), m.rect.height()),
            dpi: m.dpi(),
            scale: super::scale_for_dpi(m.dpi()),
            primary: m.primary,
        })
        .collect::<Vec<_>>();
    items.sort_unstable_by_key(|m| m.id);
    items
}

fn primary_change(old: &[Monitor], new: &[Monitor]) -> usize {
    let primary = |list: &[Monitor]| list.iter().find(|m| m.primary).copied();
    let (Some(before), Some(after)) = (primary(old), primary(new)) else {
        return SCF_SCALE | SCF_PHYSICAL;
    };
    let mut mask = 0;
    if before.scale != after.scale {
        mask |= SCF_SCALE;
    }
    if before.size != after.size || before.id != after.id || before.dpi != after.dpi {
        mask |= SCF_PHYSICAL;
    }
    mask
}

struct EventTarget {
    duplicate: usize,
    event: Arc<Event>,
}

impl Drop for EventTarget {
    fn drop(&mut self) {
        handles::close(self.duplicate as HANDLE);
    }
}

#[derive(Clone)]
enum Target {
    Event(Arc<EventTarget>),
    Window {
        device: i32,
        window: Weak<window::Window>,
        queue: Weak<message::Queue>,
        msg: u32,
    },
}

struct State {
    next: u32,
    monitors: Vec<Monitor>,
    entries: Vec<(u32, Target)>,
}

static STATE: Mutex<State> = Mutex::new(State {
    next: 0,
    monitors: Vec::new(),
    entries: Vec::new(),
});

fn register(target: Target) -> Result<u32, HRESULT> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    if state.entries.is_empty() {
        state.monitors = snapshot();
    }
    let token = loop {
        state.next = (state.next.wrapping_add(1) & 0x7fff_ffff).max(1);
        if !state.entries.iter().any(|(id, _)| *id == state.next) {
            break state.next;
        }
    };
    state.entries.push((token, target));
    Ok(token)
}

fn revoke(cookie: usize, matches: impl Fn(&Target) -> bool) -> HRESULT {
    let removed = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = state
            .entries
            .iter()
            .position(|(id, target)| *id as usize == cookie && matches(target))
        else {
            return E_INVALIDARG;
        };
        state.entries.swap_remove(pos)
    };
    // Close a duplicated event after releasing the registration lock.
    drop(removed);
    S_OK
}

pub unsafe extern "win64" fn RegisterScaleChangeEvent(
    event: HANDLE,
    cookie: *mut usize,
) -> HRESULT {
    if !accessible(cookie, 1, true) {
        return E_POINTER;
    }
    let Some(duplicate) = handles::duplicate(event) else {
        return E_HANDLE;
    };
    let Some(event) = handles::get_as::<Event>(duplicate) else {
        handles::close(duplicate);
        return E_HANDLE;
    };
    let target = EventTarget {
        duplicate: duplicate as usize,
        event,
    };
    match register(Target::Event(Arc::new(target))) {
        Ok(token) => {
            cookie.write_unaligned(token as usize);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn UnregisterScaleChangeEvent(cookie: usize) -> HRESULT {
    revoke(cookie, |target| matches!(target, Target::Event(_)))
}

pub unsafe extern "win64" fn RegisterScaleChangeNotifications(
    device: i32,
    hwnd: HWND,
    msg: u32,
    cookie: *mut u32,
) -> HRESULT {
    if !accessible(cookie, 1, true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    if !matches!(device, 0 | 1) || msg > u16::MAX as u32 {
        return E_INVALIDARG;
    }
    let Some(window) = window::get(hwnd as usize) else {
        return INVALID_WINDOW;
    };
    let Some(queue) = message::queue_of(window.tid) else {
        return INVALID_WINDOW;
    };
    let target = Target::Window {
        device,
        window: Arc::downgrade(&window),
        queue: Arc::downgrade(&queue),
        msg,
    };
    match register(target) {
        Ok(token) => {
            cookie.write_unaligned(token);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn RevokeScaleChangeNotifications(device: i32, cookie: u32) -> HRESULT {
    if cookie & 0x8000_0000 != 0 {
        return super::factory137::revoke_device_sink(device, cookie);
    }
    revoke(
        cookie as usize,
        |target| matches!(target,Target::Window{device: actual,..} if device == *actual),
    )
}

pub unsafe extern "win64" fn GetDpiForShellUIComponent(component: i32) -> u32 {
    if !matches!(component, 0..=2) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Taskbar, notification area and desk bands share the system display.
    window::GetDpiForSystem()
}

// Called after publication of the new monitor cache. Do not call USER32
// window procedures, create thread state, or wait for a guest on the UI
// thread. Take the snapshot under the same lock used to add a subscriber.
pub(crate) fn display_scales_changed() {
    unsafe { super::factory137::refresh_device_sinks() };
    let (flags, targets) = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state.entries.is_empty() {
            return;
        }
        let monitors = snapshot();
        if state.monitors == monitors {
            return;
        }
        let flags = primary_change(&state.monitors, &monitors);
        state.monitors = monitors;
        (flags, state.entries.clone())
    };
    for (_, target) in targets {
        match target {
            Target::Event(event) => event.event.set(),
            Target::Window {
                window, queue, msg, ..
            } if flags != 0 => {
                if let (Some(window), Some(queue)) = (window.upgrade(), queue.upgrade()) {
                    queue.post(MSG {
                        hwnd: window.hwnd,
                        message: msg,
                        wparam: flags,
                        time: tick_ms(),
                        ..MSG::default()
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads;
    use crate::macos::display;
    use std::ptr::{null, null_mut};

    #[test]
    fn changes_signal_the_duplicated_event_and_post_to_the_creating_queue() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(display::get(), || unsafe {
            display::update_from_host_surface(900, 600, 1.0, 60);
            let _queue = message::current_queue();
            let owner = window::create_virtual_dialog_hwnd(
                "ScaleOwner",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert!(!owner.is_null());
            let event = threads::CreateEventW(null_mut(), FALSE, FALSE, null());
            let other = handles::duplicate(event).unwrap();
            let mut raw = [0xccu8; 10];
            let cookie = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(RegisterScaleChangeEvent(null_mut(), cookie), E_HANDLE);
            assert_eq!(raw, [0xcc; 10]);
            assert_eq!(RegisterScaleChangeEvent(event, cookie), S_OK);
            let cookie = cookie.read_unaligned();
            assert_ne!(cookie, 0);
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            assert_ne!(threads::CloseHandle(event), FALSE);
            const NOTIFY: u32 = 0x8367;
            let mut token = 123;
            assert_eq!(
                RegisterScaleChangeNotifications(2, owner, NOTIFY, &mut token),
                E_INVALIDARG
            );
            assert_eq!(token, 0);
            assert_eq!(
                RegisterScaleChangeNotifications(0, owner, NOTIFY, &mut token),
                S_OK
            );
            assert_ne!(token, 0);
            assert_eq!(RevokeScaleChangeNotifications(1, token), E_INVALIDARG);
            assert_eq!(UnregisterScaleChangeEvent(token as usize), E_INVALIDARG);
            display::update_from_host_surface(900, 600, 1.0, 75);
            assert_eq!(threads::WaitForSingleObject(other, 0), 258);
            display::update_from_host_surface(1800, 1200, 2.0, 75);
            assert_eq!(threads::WaitForSingleObject(other, 0), 0);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, owner, NOTIFY, NOTIFY, message::PM_REMOVE),
                TRUE
            );
            assert_ne!(msg.wparam & SCF_PHYSICAL, 0);
            assert_eq!(RevokeScaleChangeNotifications(0, token), S_OK);
            assert_eq!(UnregisterScaleChangeEvent(cookie), S_OK);
            assert_eq!(UnregisterScaleChangeEvent(cookie), E_INVALIDARG);
            display::update_from_host_surface(900, 600, 1.0, 60);
            assert_eq!(threads::WaitForSingleObject(other, 0), 258);
            assert_eq!(
                message::PeekMessageW(&mut msg, owner, NOTIFY, NOTIFY, message::PM_REMOVE),
                FALSE
            );
            assert_ne!(threads::CloseHandle(other), FALSE);
            assert_ne!(window::DestroyWindow(owner), FALSE);
        });
    }

    #[test]
    fn shell_component_dpi_and_scale_thresholds() {
        unsafe {
            for component in 0..=2 {
                assert_eq!(
                    GetDpiForShellUIComponent(component),
                    window::GetDpiForSystem()
                );
            }
            assert_eq!(GetDpiForShellUIComponent(3), 0);
        }
        let m = Monitor {
            id: 1,
            size: (1000, 600),
            scale: 100,
            dpi: 96,
            primary: true,
        };
        assert_eq!(primary_change(&[m], &[m]), 0);
        assert_eq!(
            primary_change(&[m], &[Monitor { scale: 200, ..m }]),
            SCF_SCALE
        );
        assert_eq!(
            primary_change(&[m], &[Monitor { id: 3, ..m }]),
            SCF_PHYSICAL
        );
    }
}
