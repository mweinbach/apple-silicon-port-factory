//! Process-local DDE QoS. Raw DDE binds the client's settings when the
//! server acknowledges WM_DDE_INITIATE. DDEML binds the client's
//! CONVCONTEXT to its established endpoint. Subsequent window changes
//! affect only new conversations. See Microsoft Learn DdeSetQualityOfService.

use super::*;
use crate::advapi32::DdeIdentity;
use crate::types::{err, HWND};
use crate::user32::window;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
struct Quality {
    size: u32,
    level: u32,
    dynamic: u8,
    effective: u8,
    reserved: u16,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            size: 12,
            level: 2,
            dynamic: 0,
            effective: 1,
            reserved: 0,
        }
    }
}

impl Quality {
    fn validate(self) -> Result<Self, u32> {
        if self.size != 12 || self.level > 3 || self.dynamic > 1 || self.effective > 1 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(self)
    }

    fn capture(self) -> Result<DdeIdentity, u32> {
        self.validate()?;
        DdeIdentity::capture(self.level, self.dynamic != 0, self.effective != 0)
    }
}

pub(super) fn from_context(context: [u32; 9]) -> Result<DdeIdentity, u32> {
    if context[0] == 24 || context[6] == 0 {
        return Quality::default().capture();
    }
    Quality {
        size: context[6],
        level: context[7],
        dynamic: context[8] as u8,
        effective: (context[8] >> 8) as u8,
        reserved: 0,
    }
    .capture()
}

type Pair = (usize, usize);

struct Offer {
    atoms: u32,
    quality: Quality,
    identity: Result<DdeIdentity, u32>,
}

#[derive(Default)]
struct Raw {
    preferences: HashMap<usize, Quality>,
    pending: HashMap<Pair, Arc<Offer>>,
    active: HashMap<Pair, (Quality, Result<DdeIdentity, u32>)>,
}

static RAW: OnceLock<Mutex<Raw>> = OnceLock::new();

fn raw() -> &'static Mutex<Raw> {
    RAW.get_or_init(Default::default)
}

pub(in crate::user32) fn forget(hwnd: usize) {
    if let Some(table) = RAW.get() {
        let mut state = table.lock().unwrap();
        state.preferences.remove(&hwnd);
        state
            .pending
            .retain(|(client, server), _| *client != hwnd && *server != hwnd);
        state
            .active
            .retain(|(client, server), _| *client != hwnd && *server != hwnd);
    }
}

pub(in crate::user32) struct Initiate(Pair, Arc<Offer>);

impl Drop for Initiate {
    fn drop(&mut self) {
        let mut state = raw().lock().unwrap();
        if state
            .pending
            .get(&self.0)
            .is_some_and(|e| Arc::ptr_eq(e, &self.1))
        {
            state.pending.remove(&self.0);
        }
    }
}

pub(in crate::user32) fn before_send(
    recipient: usize,
    msg: u32,
    sender: usize,
    lp: isize,
) -> Option<Initiate> {
    if !matches!(msg, 0x3e0 | 0x3e1 | 0x3e4) || recipient == sender {
        return None;
    }
    let owner = window::get(sender)?;
    if owner.tid != crate::teb::thread_id() || !window::exists(recipient) {
        return None;
    }
    match msg {
        0x3e0 => {
            let key = (sender, recipient);
            let quality = raw()
                .lock()
                .unwrap()
                .preferences
                .get(&sender)
                .copied()
                .unwrap_or_default();
            let offer = Arc::new(Offer {
                atoms: lp as u32,
                quality,
                identity: quality.capture(),
            });
            let mut state = raw().lock().unwrap();
            if state.pending.contains_key(&key) || state.active.contains_key(&key) {
                return None;
            }
            state.pending.insert(key, offer.clone());
            Some(Initiate(key, offer))
        }
        0x3e4 => {
            let key = (recipient, sender);
            let mut state = raw().lock().unwrap();
            let requested = state.pending.get(&key)?.atoms;
            // WM_DDE_INITIATE and its synchronous ACK use packed atoms,
            // not the global-memory packets used by later data messages.
            let accepted = u32::try_from(lp).ok()?;
            for mask in [0xffff, 0xffff0000] {
                if accepted & mask == 0
                    || (requested & mask != 0 && (accepted ^ requested) & mask != 0)
                {
                    return None;
                }
            }
            let offer = state.pending.remove(&key)?;
            state.active.insert(key, (offer.quality, offer.identity.clone()));
            None
        }
        _ => {
            let mut table = raw().lock().unwrap();
            for key in [(recipient, sender), (sender, recipient)] {
                table.pending.remove(&key);
                table.active.remove(&key);
            }
            None
        }
    }
}

pub unsafe extern "win64" fn DdeSetQualityOfService(
    client: HWND,
    new: *const u8,
    previous: *mut u8,
) -> BOOL {
    let Some(window) = window::get(client as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if window.tid != crate::teb::thread_id() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if new.is_null() || previous.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(new as usize, 12, false) || !guest::valid(previous as usize, 12, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let qos = Quality {
        size: new.cast::<u32>().read_unaligned(),
        level: new.add(4).cast::<u32>().read_unaligned(),
        dynamic: new.add(8).read(),
        effective: new.add(9).read(),
        reserved: 0,
    };
    if let Err(code) = qos.validate() {
        set_error(code);
        return FALSE;
    }
    let old = raw()
        .lock()
        .unwrap()
        .preferences
        .insert(window.hwnd, qos)
        .unwrap_or_default();
    previous.cast::<Quality>().write_unaligned(old);
    TRUE
}

pub(super) fn apply(identity: Result<DdeIdentity, u32>) -> BOOL {
    match identity {
        Ok(identity) => {
            identity.apply();
            TRUE
        }
        Err(error) => {
            set_error(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn DdeGetQualityOfService(
    client: HWND,
    server: HWND,
    qos: *mut u8,
) -> BOOL {
    let Some(client_win) = window::get(client as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if qos.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(qos as usize, 12, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let server_hwnd = if server.is_null() {
        None
    } else {
        let Some(server_win) = window::get(server as usize) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        Some(server_win.hwnd)
    };
    let result = {
        let state = raw().lock().unwrap();
        if let Some(sh) = server_hwnd {
            let key = (client_win.hwnd, sh);
            state
                .active
                .get(&key)
                .map(|(q, _)| *q)
                .or_else(|| state.pending.get(&key).map(|o| o.quality))
        } else {
            Some(
                state
                    .preferences
                    .get(&client_win.hwnd)
                    .copied()
                    .unwrap_or_default(),
            )
        }
    };
    let Some(found) = result else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    qos.cast::<Quality>().write_unaligned(found);
    TRUE
}

pub unsafe extern "win64" fn ImpersonateDdeClientWindow(client: HWND, server: HWND) -> BOOL {
    let key = (client as usize, server as usize);
    let (Some(_client), Some(server)) = (window::get(key.0), window::get(key.1)) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if server.tid != crate::teb::thread_id() {
        set_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let identity = raw().lock().unwrap().active.get(&key).map(|(_, id)| id.clone());
    apply(identity.unwrap_or(Err(err::ERROR_ACCESS_DENIED)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32;
    use std::ptr::{null, null_mut};

    #[test]
    fn only_a_matched_conversation_can_apply_the_original_quality() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        unsafe {
            let create = || {
                window::CreateWindowExW(
                    0,
                    crate::strings::to_wide_z("STATIC").as_ptr(),
                    null(),
                    crate::user32::ws::POPUP,
                    0,
                    0,
                    90,
                    90,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                )
            };
            let c = create();
            let s = create();
            assert!(!c.is_null() && !s.is_null());
            let mut value = [0u8; 14];
            let new = value.as_mut_ptr().add(1);
            new.cast::<Quality>().write_unaligned(Quality {
                level: 1,
                ..Quality::default()
            });
            let mut output = [0xc5u8; 14];
            let old = output.as_mut_ptr().add(1);
            assert_eq!(DdeSetQualityOfService(c, new, old), TRUE);
            assert_eq!(old.cast::<Quality>().read_unaligned(), Quality::default());
            assert_eq!((output[0], output[13]), (0xc5, 0xc5));
            assert_eq!(DdeGetQualityOfService(c, null_mut(), old), TRUE);
            assert_eq!(old.cast::<Quality>().read_unaligned().level, 1);
            assert_eq!(DdeGetQualityOfService(c, s, old), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(ImpersonateDdeClientWindow(c, s), FALSE);
            let pending = before_send(s as usize, 0x3e0, c as usize, 0x10002).unwrap();
            before_send(c as usize, 0x3e4, s as usize, 0x20001);
            assert_eq!(ImpersonateDdeClientWindow(c, s), FALSE);
            before_send(c as usize, 0x3e4, s as usize, 0x10002);
            drop(pending);
            new.cast::<Quality>().write_unaligned(Quality {
                level: 0,
                ..Quality::default()
            });
            assert_eq!(DdeSetQualityOfService(c, new, old), TRUE);
            assert_eq!(old.cast::<Quality>().read_unaligned().level, 1);
            // Active conversation retains the QoS captured at WM_DDE_INITIATE,
            // while querying with NULL server observes the updated client preference.
            assert_eq!(DdeGetQualityOfService(c, s, old), TRUE);
            assert_eq!(old.cast::<Quality>().read_unaligned().level, 1);
            assert_eq!(DdeGetQualityOfService(c, null_mut(), old), TRUE);
            assert_eq!(old.cast::<Quality>().read_unaligned().level, 0);
            assert_eq!(DdeGetQualityOfService(null_mut(), s, old), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(DdeGetQualityOfService(c, s, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(ImpersonateDdeClientWindow(c, s), TRUE);
            let mut level = 0u32;
            let mut size = 0;
            let inspected = advapi32::GetTokenInformation(
                -5isize as HANDLE,
                9,
                std::ptr::addr_of_mut!(level).cast(),
                4,
                &mut size,
            );
            assert_eq!(advapi32::RevertToSelf(), TRUE);
            assert_eq!((inspected, level, size), (TRUE, 1, 4));
            crate::user32::message::PostMessageW(s, 0x3e1, c as usize, 0);
            assert_eq!(ImpersonateDdeClientWindow(c, s), FALSE);
            assert_eq!(window::DestroyWindow(c), TRUE);
            assert_eq!(window::DestroyWindow(s), TRUE);
        }
    }
}
