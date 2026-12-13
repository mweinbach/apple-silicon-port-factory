//! Read-only Network Location Awareness for WSALookupService. SDK layouts
//! from mswsock.h, Winsock flags from winsock2.h. See Microsoft Learn,
//! "The Role of NLA", "Querying NLA" and "Notification from NLA". The
//! guest does not have an NLA domain/profile database. Identify active
//! networks by subnet, the documented fallback. Never probe the Internet.

use super::*;
use crate::misc::iphlpapi::{network_location_adapters, NetworkLocationAdapter};
use crate::misc::nsi::{watch_network_locations, NetworkLocationWatch};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Mutex, Weak};

pub(super) const CLASS: Guid = crate::com::guid("0037e515-b5c9-4a43-bada-8b48a87ad239");
const WSASYSNOTREADY: u32 = 10091;
const RESULT_IS_ADDED: u32 = 0x10;
const RESULT_IS_CHANGED: u32 = 0x20;
const RESULT_IS_DELETED: u32 = 0x40;

const NLA_INTERFACE: u32 = 1;
const NLA_CONNECTIVITY: u32 = 3;
const NLA_NETWORK_UNKNOWN: u32 = 3;
const NLA_INTERNET_UNKNOWN: u32 = 0;

#[derive(Default)]
struct Filter {
    name: String,
    ipv4: bool,
    ipv6: bool,
}

type Snapshot = BTreeMap<String, Arc<Instance>>;

fn subnet(address: IpAddr, prefix: u8) -> Option<String> {
    let bits = match address {
        IpAddr::V4(addr) if prefix <= 32 => {
            let mask = u32::MAX.checked_shl(32 - prefix as u32).unwrap_or(0);
            IpAddr::from((u32::from(addr) & mask).to_be_bytes())
        }
        IpAddr::V6(addr) if prefix <= 128 => {
            let mask = u128::MAX.checked_shl(128 - prefix as u32).unwrap_or(0);
            IpAddr::from((u128::from(addr) & mask).to_be_bytes())
        }
        _ => return None,
    };
    Some(format!("{bits}/{prefix}"))
}

// A variable-length NLA_INTERFACE describes each member of this network.
// Each nextOffset is relative to its own header, including DWORD padding.
// The final NLA_CONNECTIVITY reports unknowns rather than guessing reachability
// from a link flag or issuing a network probe.
fn describe(name: String, adapters: BTreeSet<&NetworkLocationAdapter>) -> Instance {
    let mut blob = Vec::new();
    for adapter in adapters {
        let start = blob.len();
        // IP Helper publishes the bounded braced adapter GUID here.
        let size = (20 + adapter.name.len() + 1).next_multiple_of(4);
        for value in [
            NLA_INTERFACE,
            size as u32,
            size as u32,
            adapter.if_type,
            adapter.speed,
        ] {
            blob.extend(value.to_le_bytes());
        }
        blob.extend(adapter.name.as_bytes());
        blob.resize(start + size, 0);
    }
    for value in [
        NLA_CONNECTIVITY,
        20,
        0,
        NLA_NETWORK_UNKNOWN,
        NLA_INTERNET_UNKNOWN,
    ] {
        blob.extend(value.to_le_bytes());
    }
    Instance {
        namespace: NS_NLA,
        id: CLASS,
        name,
        blob: Some(blob),
        ..Instance::default()
    }
}

impl Filter {
    fn snapshot(&self, adapters: &[NetworkLocationAdapter]) -> Snapshot {
        let mut networks: BTreeMap<String, BTreeSet<&NetworkLocationAdapter>> = BTreeMap::new();
        for interface in adapters {
            for &(address, prefix) in &interface.networks {
                if (address.is_ipv4() && !self.ipv4) || (address.is_ipv6() && !self.ipv6) {
                    continue;
                }
                if let Some(key) = subnet(address, prefix) {
                    if self.name.is_empty() || self.name.eq_ignore_ascii_case(&key) {
                        networks.entry(key).or_default().insert(interface);
                    }
                }
            }
        }
        networks
            .into_iter()
            .map(|(name, members)| {
                let item = Arc::new(describe(name.clone(), members));
                (name, item)
            })
            .collect()
    }
}

pub(super) struct Locations {
    filter: Filter,
    previous: Snapshot,
    pending: Option<Snapshot>,
    subscribed: bool,
    watch: Option<Arc<NetworkLocationWatch>>,
    pub(super) exclusive: bool,
}

// All pending lookups need the same adapter change feed. Hold one weak
// reference so the final cancellation can release the passive observer.
fn shared_watch() -> Result<Arc<NetworkLocationWatch>, u32> {
    static WATCH: Mutex<Weak<NetworkLocationWatch>> = Mutex::new(Weak::new());
    let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(active) = watch.upgrade() {
        return Ok(active);
    }
    let active =
        Arc::new(watch_network_locations(notify::network_changed).map_err(|_| WSASYSNOTREADY)?);
    *watch = Arc::downgrade(&active);
    Ok(active)
}

impl Locations {
    pub(super) unsafe fn begin(q: &Query, wide: bool) -> Result<Option<Self>, u32> {
        let provider = if q.provider.is_null() {
            None
        } else {
            Some(read(q.provider)?.to_bytes())
        };
        let id = if q.id.is_null() {
            None
        } else {
            Some(read(q.id)?)
        };
        let exclusive = q.namespace == NS_NLA || provider == Some(NLA) || id == Some(CLASS);
        if exclusive {
            if !matches!(q.namespace, 0 | NS_NLA) || provider.is_some_and(|v| v != NLA) {
                return Err(WSAEINVAL);
            }
            if id.is_some_and(|v| v != CLASS) {
                return Err(WSASERVICE_NOT_FOUND);
            }
            if !q.version.is_null()
                || !string(q.context, wide)?.is_empty()
                || !string(q.query, wide)?.is_empty()
            {
                return Err(WSAEINVAL);
            }
        } else if q.namespace != 0
            || provider.is_some()
            || id.is_some()
            || !q.version.is_null()
            || !string(q.name, wide)?.is_empty()
            || !string(q.context, wide)?.is_empty()
            || !string(q.query, wide)?.is_empty()
        {
            return Ok(None);
        }

        let mut filter = Filter {
            name: string(q.name, wide)?,
            ipv4: q.protocol_count == 0,
            ipv6: q.protocol_count == 0,
        };
        readable(q.protocols, q.protocol_count)?;
        for index in 0..q.protocol_count {
            let [family, protocol] = q.protocols.add(index as usize).read_unaligned();
            if !matches!(family, 0 | 2 | 23) || !(0..=255).contains(&protocol) {
                if exclusive {
                    return Err(WSAEINVAL);
                }
                continue;
            }
            filter.ipv4 |= matches!(family, 0 | 2);
            filter.ipv6 |= matches!(family, 0 | 23);
        }
        if !filter.ipv4 && !filter.ipv6 {
            return Ok(None);
        }
        let adapters = network_location_adapters().map_err(|_| WSASYSNOTREADY)?;
        let previous = filter.snapshot(&adapters);
        Ok(Some(Self {
            filter,
            previous,
            pending: None,
            watch: None,
            subscribed: false,
            exclusive,
        }))
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = Row> + '_ {
        self.previous.values().map(|value| (value.clone(), 0))
    }

    pub(super) fn subscribe(&mut self, asynchronous: bool) -> Result<(), u32> {
        // Register first, then compare the latest network view. This closes
        // the race between the initial enumeration and an async subscription.
        if asynchronous && self.pending.is_none() {
            self.watch = Some(shared_watch()?);
        }
        if self.pending.is_none() {
            let Ok(adapters) = network_location_adapters() else {
                self.stop();
                return Err(WSASYSNOTREADY);
            };
            self.observe(&adapters);
        }
        self.subscribed = true;
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        self.watch = None;
    }

    pub(super) fn observe(&mut self, adapters: &[NetworkLocationAdapter]) {
        if self.pending.is_none() {
            let snapshot = self.filter.snapshot(adapters);
            if snapshot != self.previous {
                self.pending = Some(snapshot);
            }
        }
    }

    pub(super) fn stale(&self) -> bool {
        self.pending.is_some()
    }

    // WSA_E_NO_MORE separates the initial set and each subsequent batch.
    // Keep the observed snapshot until all of its results have been exposed,
    // even if another adapter change arrives while a caller retries a buffer.
    pub(super) fn changes(&mut self) -> Result<Vec<Row>, u32> {
        if !self.subscribed {
            return Ok(Vec::new());
        }
        if self.pending.is_none() {
            let adapters = network_location_adapters().map_err(|_| WSASYSNOTREADY)?;
            self.observe(&adapters);
        }
        let Some(current) = self.pending.take() else {
            return Ok(Vec::new());
        };
        let mut rows = Vec::new();
        for (name, value) in &current {
            match self.previous.get(name) {
                Some(prior) if prior == value => (),
                Some(_) => rows.push((value.clone(), RESULT_IS_CHANGED)),
                None => rows.push((value.clone(), RESULT_IS_ADDED)),
            }
        }
        for (name, prior) in &self.previous {
            if !current.contains_key(name) {
                rows.push((prior.clone(), RESULT_IS_DELETED));
            }
        }
        self.previous = current;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests;
