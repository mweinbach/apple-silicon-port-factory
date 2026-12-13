//! The process-local namespace shared by Winsock 1.1 and Winsock 2. No
//! registration changes a host service, DNS record, or provider configuration.

use super::Guid;
use crate::misc::ws2_32::namespace::changed;
use std::sync::{Arc, LazyLock, Mutex};

const WSAEALREADY: u32 = 10037;
const WSAETOOMANYREFS: u32 = 10059;
const WSASERVICE_NOT_FOUND: u32 = 10108;
const WSATYPE_NOT_FOUND: u32 = 10109;
const ERROR_ALREADY_REGISTERED: u32 = 1242;
const ERROR_SERVICE_NOT_FOUND: u32 = 1243;

pub(crate) const NS_TCPIP_LOCAL: u32 = 10;

#[derive(Clone, Default)]
pub(crate) struct ClassValue {
    pub name: String,
    pub namespace: u32,
    pub kind: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Default)]
pub(crate) struct ServiceClass {
    pub id: Guid,
    pub name: String,
    pub values: Vec<ClassValue>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Address {
    pub local: Vec<u8>,
    pub remote: Vec<u8>,
    pub socket_type: i32,
    pub protocol: i32,
    // Additional Winsock 1 SERVICE_ADDRESS fields.
    pub kind: u32,
    pub flags: u32,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Instance {
    pub namespace: u32,
    pub id: Guid,
    pub name: String,
    pub context: String,
    pub version: Option<u32>,
    pub comment: String,
    pub locale: String,
    pub machine: String,
    pub display: u32,
    pub time: u32,
    pub addresses: Vec<Address>,
    pub blob: Option<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Register,
    Deregister,
    Delete,
}

struct Entry {
    instance: Arc<Instance>,
    active: bool,
}

#[derive(Default)]
struct Catalog {
    classes: Vec<Arc<ServiceClass>>,
    entries: Vec<Entry>,
    pending: Vec<(Instance, Action)>,
}

static STATE: LazyLock<Mutex<Catalog>> = LazyLock::new(|| Mutex::new(Catalog::default()));

pub(crate) fn install(class: ServiceClass) -> Result<(), u32> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .classes
        .iter()
        .any(|c| c.id == class.id || c.name.eq_ignore_ascii_case(&class.name))
    {
        return Err(WSAEALREADY);
    }
    state.classes.push(Arc::new(class));
    drop(state);
    changed();
    Ok(())
}

pub(crate) fn remove(id: Guid) -> Result<(), u32> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let i = state
        .classes
        .iter()
        .position(|c| c.id == id)
        .ok_or(WSATYPE_NOT_FOUND)?;
    if state.entries.iter().any(|s| s.instance.id == id)
        || state.pending.iter().any(|(s, _)| s.id == id)
    {
        return Err(WSAETOOMANYREFS);
    }
    state.classes.remove(i);
    drop(state);
    changed();
    Ok(())
}

pub(crate) fn class_id(name: &str) -> Option<Guid> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .classes
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
        .map(|c| c.id)
}

pub(crate) fn class(id: Guid) -> Option<Arc<ServiceClass>> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .classes
        .iter()
        .find(|c| c.id == id)
        .cloned()
}

pub(crate) fn snapshot(
    namespace: u32,
    id: Option<Guid>,
    name: &str,
    context: &str,
) -> Vec<Arc<Instance>> {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state
        .entries
        .iter()
        .filter(|e| e.active)
        .map(|e| &e.instance)
        .filter(|s| {
            (namespace == 0 || s.namespace == namespace)
                && id.is_none_or(|g| g == s.id)
                && (name.is_empty() || s.name.eq_ignore_ascii_case(name))
                && (context.is_empty() || s.context.eq_ignore_ascii_case(context))
        })
        .cloned()
        .collect()
}

impl Catalog {
    fn apply(
        &mut self,
        mut data: Instance,
        action: Action,
        multiple: bool,
        legacy: bool,
    ) -> Result<(), u32> {
        let found = self.entries.iter().position(|entry| {
            let old = &entry.instance;
            old.namespace == data.namespace
                && old.id == data.id
                && old.name.eq_ignore_ascii_case(&data.name)
                && old.context.eq_ignore_ascii_case(&data.context)
        });
        let Some(index) = found else {
            if action != Action::Register {
                return Err(if legacy {
                    ERROR_SERVICE_NOT_FOUND
                } else {
                    WSASERVICE_NOT_FOUND
                });
            }
            self.entries.push(Entry {
                instance: Arc::new(data),
                active: true,
            });
            return Ok(());
        };
        let entry = &mut self.entries[index];
        if action == Action::Register {
            if legacy && entry.active {
                return Err(ERROR_ALREADY_REGISTERED);
            }
            if multiple {
                let mut merged = entry.instance.addresses.clone();
                for address in data.addresses {
                    if !merged.contains(&address) {
                        merged.push(address);
                    }
                }
                data.addresses = merged;
            }
            entry.instance = Arc::new(data);
            entry.active = true;
        } else {
            if multiple {
                let addresses = &mut Arc::make_mut(&mut entry.instance).addresses;
                if !data.addresses.iter().all(|a| addresses.contains(a)) {
                    return Err(WSASERVICE_NOT_FOUND);
                }
                addresses.retain(|address| !data.addresses.contains(address));
                if !addresses.is_empty() {
                    return Ok(());
                }
            }
            if action == Action::Delete {
                self.entries.remove(index);
            } else {
                Arc::make_mut(&mut entry.instance).addresses.clear();
                entry.active = false;
            }
        }
        Ok(())
    }
}

pub(crate) fn update(data: Instance, action: Action, multiple: bool) -> Result<(), u32> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .apply(data, action, multiple, false)?;
    changed();
    Ok(())
}

pub(super) fn legacy_update(data: Instance, action: Action, defer: bool) -> Result<(), u32> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if defer {
        state.pending.push((data, action));
        Ok(())
    } else {
        state.apply(data, action, false, true)?;
        drop(state);
        changed();
        Ok(())
    }
}

pub(super) fn flush(namespace: u32) -> Result<(), u32> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut result = Ok(());
    let mut committed = false;
    for (data, action) in std::mem::take(&mut state.pending) {
        if namespace == 0 || data.namespace == namespace {
            let outcome = state.apply(data, action, false, true);
            committed |= outcome.is_ok();
            result = result.and(outcome);
        } else {
            state.pending.push((data, action));
        }
    }
    drop(state);
    if committed {
        changed();
    }
    result
}
