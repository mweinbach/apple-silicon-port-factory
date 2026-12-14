//! Process-local notifications for the three SL_EVENT_* identifiers in
//! the Windows SDK slpublic.h. The HSLC used for registration is optional.
//! Registrations follow a live guest handle and kernel event identity.
//! A cached Arc can outlive CloseHandle, and handle values can be reused.

use super::queries::{name, read_id, valid, Id};
use crate::handles::{get_as, Event};
use crate::types::*;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

const SL_E_INVALID_EVENT_ID: HRESULT = 0xc004_f019u32 as i32;
const SL_E_EVENT_NOT_REGISTERED: HRESULT = 0xc004_f01au32 as i32;
const SL_E_EVENT_ALREADY_REGISTERED: HRESULT = 0xc004_f01bu32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    State,
    Policy,
    Notification,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Key {
    app: Id,
    kind: Kind,
}

unsafe fn key(event_name: LPCWSTR, app: *const GUID) -> Result<Key, HRESULT> {
    let app = read_id(app).ok_or(E_INVALIDARG)?;
    let kind = match name(event_name).ok_or(E_INVALIDARG)?.as_str() {
        "msft:rm/event/licensingstatechanged" => Kind::State,
        "msft:rm/event/policychanged" => Kind::Policy,
        "msft:rm/event/usernotification" => Kind::Notification,
        _ => return Err(SL_E_INVALID_EVENT_ID),
    };
    Ok(Key { app, kind })
}

struct Listener {
    key: Key,
    handle: usize,
    object: u64,
}

impl Listener {
    fn event(&self) -> Option<Arc<Event>> {
        get_as::<Event>(self.handle as HANDLE).filter(|object| object.obj_id() == self.object)
    }
}

static LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());

fn with_listeners<T>(f: impl FnOnce(&mut Vec<Listener>) -> T) -> T {
    let mut listeners = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
    listeners.retain(|listener| listener.event().is_some());
    f(&mut listeners)
}

unsafe fn registration(
    session: HANDLE,
    id: LPCWSTR,
    app: *const GUID,
    handle: HANDLE,
    add: bool,
) -> HRESULT {
    if !session.is_null() && !valid(session) {
        return E_INVALIDARG;
    }
    let key = match key(id, app) {
        Ok(key) => key,
        Err(error) => return error,
    };
    let Some(event) = get_as::<Event>(handle) else {
        return E_INVALIDARG;
    };
    let object = event.obj_id();
    with_listeners(|listeners| {
        let index = listeners
            .iter()
            .position(|item| item.key == key && item.object == object);
        match (add, index) {
            (true, None) => {
                if listeners.len() >= 4096 || listeners.try_reserve(1).is_err() {
                    return E_OUTOFMEMORY;
                }
                listeners.push(Listener {
                    key,
                    handle: handle as usize,
                    object,
                });
                S_OK
            }
            (false, Some(index)) => {
                listeners.swap_remove(index);
                S_OK
            }
            (true, Some(_)) => SL_E_EVENT_ALREADY_REGISTERED,
            (false, None) => SL_E_EVENT_NOT_REGISTERED,
        }
    })
}

pub unsafe extern "win64" fn SLRegisterEvent(
    session: HANDLE,
    id: LPCWSTR,
    app: *const GUID,
    event: HANDLE,
) -> HRESULT {
    registration(session, id, app, event, true)
}

pub unsafe extern "win64" fn SLUnregisterEvent(
    session: HANDLE,
    id: LPCWSTR,
    app: *const GUID,
    event: HANDLE,
) -> HRESULT {
    registration(session, id, app, event, false)
}

pub(super) unsafe fn is_administrator() -> bool {
    // SLFireEvent and removing a SAM inventory item require an administrator. Use the effective guest
    // security context, including any restrictions on its enabled groups.
    const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut member = FALSE;
    let previous = crate::teb::last_error();
    let ok = crate::advapi32::CheckTokenMembership(
        null_mut(),
        ADMINISTRATORS.as_ptr().cast(),
        &mut member,
    );
    crate::teb::set_last_error(previous);
    ok != FALSE && member != FALSE
}

fn notify(key: Key) -> HRESULT {
    // Do not hold the registry lock while releasing waiters.
    let events = with_listeners(|listeners| {
        listeners
            .iter()
            .filter(|item| item.key == key)
            .filter_map(Listener::event)
            .collect::<Vec<_>>()
    });
    if events.is_empty() {
        return SL_E_EVENT_NOT_REGISTERED;
    }
    for event in events {
        event.set();
    }
    S_OK
}

pub unsafe extern "win64" fn SLFireEvent(
    session: HANDLE,
    id: LPCWSTR,
    app: *const GUID,
) -> HRESULT {
    if !valid(session) {
        return E_INVALIDARG;
    }
    let key = match key(id, app) {
        Ok(key) => key,
        Err(error) => return error,
    };
    if !is_administrator() {
        return E_ACCESSDENIED;
    }
    notify(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::misc::{slc, sppc};
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const APP: GUID = GUID {
        data1: 0x814a8,
        data2: 1,
        data3: 2,
        data4: [3; 8],
    };
    const OTHER: GUID = GUID {
        data1: 0x814a9,
        ..APP
    };

    #[test]
    fn registrations_bind_event_identity_and_match_both_application_and_kind() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(slc::SLOpen(&mut session), S_OK);
            let a = CreateEventW(null_mut(), FALSE, FALSE, null());
            let b = CreateEventW(null_mut(), FALSE, FALSE, null());
            let c = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!a.is_null() && !b.is_null() && !c.is_null());
            let policy = to_wide_z("msft:rm/event/policychanged");
            let alerts = to_wide_z("msft:rm/event/usernotification");
            let changed = policy.as_ptr();
            let alert = alerts.as_ptr();
            assert_eq!(SLRegisterEvent(session, null(), &APP, a), E_INVALIDARG);
            assert_eq!(SLRegisterEvent(session, changed, null(), a), E_INVALIDARG);
            assert_eq!(
                SLRegisterEvent(session, changed, &APP, session),
                E_INVALIDARG
            );
            assert_eq!(
                SLRegisterEvent(session, to_wide_z("invalid").as_ptr(), &APP, a),
                SL_E_INVALID_EVENT_ID
            );
            assert_eq!(SLRegisterEvent(null_mut(), changed, &APP, a), S_OK);
            assert_eq!(
                sppc::SLRegisterEvent(session, changed, &APP, a),
                SL_E_EVENT_ALREADY_REGISTERED
            );
            assert_eq!(SLRegisterEvent(session, changed, &APP, b), S_OK);
            assert_eq!(SLRegisterEvent(session, changed, &OTHER, c), S_OK);
            assert_eq!(SLRegisterEvent(session, alert, &APP, c), S_OK);
            assert_eq!(
                SLUnregisterEvent(session, changed, &APP, c),
                SL_E_EVENT_NOT_REGISTERED
            );
            // Exercise the delivery path even when this token is non-admin.
            assert_eq!(notify(key(changed, &APP).unwrap()), S_OK);
            assert_eq!(WaitForSingleObject(a, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(b, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(c, 0), WAIT_TIMEOUT);
            assert_eq!(SLFireEvent(null_mut(), alert, &APP), E_INVALIDARG);
            assert_eq!(
                SLFireEvent(session, to_wide_z("bad").as_ptr(), &APP),
                SL_E_INVALID_EVENT_ID
            );
            let admin = is_administrator();
            crate::teb::set_last_error(0x81a7);
            assert_eq!(
                sppc::SLFireEvent(session, alert, &APP),
                if admin { S_OK } else { E_ACCESSDENIED }
            );
            assert_eq!(crate::teb::last_error(), 0x81a7);
            assert_eq!(
                WaitForSingleObject(c, 0),
                if admin { WAIT_OBJECT_0 } else { WAIT_TIMEOUT }
            );
            assert_eq!(sppc::SLUnregisterEvent(session, changed, &APP, a), S_OK);
            assert_eq!(
                SLUnregisterEvent(null_mut(), changed, &APP, a),
                SL_E_EVENT_NOT_REGISTERED
            );
            // A table or callback may still retain the object. Registration
            // ends with the guest handle even if the object outlives it.
            let retained = get_as::<Event>(b).unwrap();
            assert_ne!(CloseHandle(b), FALSE);
            assert_eq!(
                notify(key(changed, &APP).unwrap()),
                SL_E_EVENT_NOT_REGISTERED
            );
            drop(retained);
            assert_eq!(WaitForSingleObject(a, 0), WAIT_TIMEOUT);
            assert_eq!(sppc::SLClose(session), S_OK);
            assert_eq!(SLFireEvent(session, changed, &OTHER), E_INVALIDARG);
            assert_eq!(SLUnregisterEvent(session, changed, &OTHER, c), E_INVALIDARG);
            assert_eq!(SLUnregisterEvent(null_mut(), changed, &OTHER, c), S_OK);
            assert_eq!(SLUnregisterEvent(null_mut(), alert, &APP, c), S_OK);
            assert_ne!(CloseHandle(a), FALSE);
            assert_ne!(CloseHandle(c), FALSE);
        }
    }
}
