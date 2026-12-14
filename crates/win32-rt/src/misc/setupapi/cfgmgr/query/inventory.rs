//! Local objects participating in DevQuery. Device setup classes use
//! the same registry inventory as CM_Enumerate_Classes. Interface classes
//! are the runtime's supported contracts, even if no instance is connected.
//! Classes and device containers are identified by braced GUID strings.
//! Container property keys follow Wine 12.0-rc2 include/devpkey.h and
//! include/propkey.h, Copyright (C) 2010 Maarten Lankhorst for CodeWeavers.
//! LGPL-2.1-or-later. See the DeviceContainer table in the Microsoft Learn
//! reference for Device information properties.

use super::*;

pub(super) enum Subject {
    Device(DevEntry),
    Interface(DevEntry),
    Container(Container),
    Class { guid: [u8; 16], flags: u32 },
}

const CONTAINER_CONNECTED: Key = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 55);
const CONTAINER_LOCAL: Key = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 70);
const CONTAINER_PROBLEM: Key = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 83);
const HARDWARE_IDS: Key = (DEVICE, 3);
const COMPATIBLE_IDS: Key = (DEVICE, 4);

pub(super) struct Container {
    guid: GUID,
    members: Vec<DevEntry>,
    display: bool,
}

impl Container {
    // Preserve first appearance order and the identity already shared with
    // CM, SetupAPI and the matching USB audio endpoint. No synthetic root
    // container is added if there is no member with that identifier.
    fn collect(devices: Vec<DevEntry>, display: bool) -> Vec<Subject> {
        let mut groups = Vec::<Container>::new();
        let mut indices = HashMap::new();
        for device in devices {
            let Some(guid) = device_container_guid(&device) else {
                continue;
            };
            let index = *indices.entry(guid_to_bytes(&guid)).or_insert_with(|| {
                groups.push(Self {
                    guid,
                    members: Vec::new(),
                    display,
                });
                groups.len() - 1
            });
            groups[index].members.push(device);
        }
        groups.into_iter().map(Subject::Container).collect()
    }

    fn keys(&self) -> Vec<Key> {
        let mut result = vec![CONTAINER_CONNECTED, CONTAINER_LOCAL, CONTAINER_PROBLEM];
        if self.display {
            result.extend([HARDWARE_IDS, COMPATIBLE_IDS]);
        }
        result
    }

    fn value(&self, key: Key) -> Option<Value> {
        let boolean = |b| Some((DEVPROP_TYPE_BOOLEAN, vec![if b { 0xff } else { 0 }]));
        match key {
            CONTAINER_CONNECTED => boolean(self.members.iter().any(DevEntry::interface_active)),
            CONTAINER_PROBLEM => boolean(
                self.members
                    .iter()
                    .any(|device| node_status(Some(device)).1 != 0),
            ),
            CONTAINER_LOCAL => {
                boolean(guid_to_bytes(&self.guid) == guid_to_bytes(&INTERNAL_CONTAINER_GUID))
            }
            HARDWARE_IDS | COMPATIBLE_IDS if self.display => {
                // PKEY_Devices_HardwareIds and CompatibleIds aggregate all
                // child nodes. Preserve ID order and the first spelling.
                let mut ids = String::new();
                let mut seen = std::collections::HashSet::new();
                for member in &self.members {
                    for id in device_ids(member, key == COMPATIBLE_IDS) {
                        if seen.insert(id.to_ascii_lowercase()) {
                            ids.push_str(&id);
                            ids.push('\0');
                        }
                    }
                }
                if ids.is_empty() {
                    return None;
                }
                ids.push('\0');
                Some((DEVPROP_TYPE_STRING_LIST, wide_bytes(&ids)))
            }
            _ => None,
        }
    }
}

pub(super) fn class_error(cr: u32) -> HRESULT {
    (0x8007_0000 | (CM_MapCrToWin32Err(cr, 31) & 0xffff)) as HRESULT
}

impl Subject {
    pub(super) fn id(&self) -> Fallible<String> {
        match self {
            Self::Device(device) => Ok(device.instance_id()),
            Self::Container(container) => Ok(format_guid(&container.guid)),
            Self::Interface(device) => device
                .interface_path()
                .map(str::to_owned)
                .ok_or(FILE_NOT_FOUND),
            Self::Class { guid, .. } => {
                let guid = unsafe { guid.as_ptr().cast::<GUID>().read_unaligned() };
                Ok(format_guid(&guid))
            }
        }
    }

    pub(super) fn keys(&self) -> Fallible<Vec<Key>> {
        match self {
            Self::Device(device) => Ok(keys(device, false)),
            Self::Container(container) => Ok(container.keys()),
            Self::Interface(device) => Ok(keys(device, true)),
            Self::Class { guid, flags } => match registry::class_keys(*guid, *flags) {
                Ok(keys) => Ok(keys),
                // An interface class may have no registered properties.
                Err(CR_NO_SUCH_REGISTRY_KEY) if *flags == 1 => Ok(Vec::new()),
                Err(cr) => Err(class_error(cr)),
            },
        }
    }

    pub(super) fn value(&self, key: Key) -> Fallible<Option<Value>> {
        match self {
            Self::Device(device) => Ok(value(device, key, false)),
            Self::Container(container) => Ok(container.value(key)),
            Self::Interface(device) => Ok(value(device, key, true)),
            Self::Class { guid, flags } => match registry::class_value(*guid, key, *flags) {
                Ok(value) => Ok(Some(value)),
                Err(CR_NO_SUCH_VALUE | CR_NO_SUCH_REGISTRY_KEY) => Ok(None),
                Err(cr) => Err(class_error(cr)),
            },
        }
    }
}

impl Query {
    pub(super) fn check_provider(&self) -> Fallible<()> {
        match self.kind {
            // Windows returns an empty set for unknown enum values.
            0 | 13.. => Ok(()),
            INTERFACE
            | INTERFACE_DISPLAY
            | DEVICE_NODE
            | SETUP_CLASS
            | INTERFACE_CLASS_OBJECT
            | CONTAINER
            | CONTAINER_DISPLAY => Ok(()),
            _ => {
                log::warn!(
                    "DevGetObjects, DevGetObjectProperties and DevCreateObjectQuery have no provider for DEV_OBJECT_TYPE {}",
                    self.kind
                );
                Err(E_NOTIMPL)
            }
        }
    }

    pub(super) fn lookup(&self, id: &str) -> Fallible<Subject> {
        self.check_provider()?;
        match self.kind {
            INTERFACE | INTERFACE_DISPLAY => interface_entry(id).map(Subject::Interface),
            DEVICE_NODE => instance_entry(id).map(Subject::Device),
            SETUP_CLASS | INTERFACE_CLASS_OBJECT | CONTAINER | CONTAINER_DISPLAY => self
                .inventory()?
                .into_iter()
                .find(|entry| entry.id().is_ok_and(|s| s.eq_ignore_ascii_case(id))),
            _ => None,
        }
        .ok_or(FILE_NOT_FOUND)
    }

    pub(super) fn inventory(&self) -> Fallible<Vec<Subject>> {
        self.check_provider()?;
        Ok(match self.kind {
            INTERFACE | INTERFACE_DISPLAY => snapshot(true, true)
                .into_iter()
                .chain(local::entries(true, true))
                .map(Subject::Interface)
                .collect(),
            CONTAINER | CONTAINER_DISPLAY => {
                Container::collect(snapshot(true, true), self.kind == CONTAINER_DISPLAY)
            }
            DEVICE_NODE => std::iter::once(DevEntry::Root)
                .chain(live_nodes())
                .map(Subject::Device)
                .collect(),
            SETUP_CLASS => registry::setup_classes(registry::ClassQuery::All)
                .map_err(class_error)?
                .into_iter()
                .map(|guid| Subject::Class { guid, flags: 0 })
                .collect(),
            INTERFACE_CLASS_OBJECT => INTERFACES
                .into_iter()
                .map(|guid| Subject::Class { guid, flags: 1 })
                .collect(),
            _ => Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_container_metadata_deduplicates_member_ids_and_omits_the_root() {
        let member = DevEntry::Display(primary_display_adapter());
        let groups = Container::collect(vec![DevEntry::Root, member.clone(), member.clone()], true);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].id().unwrap(),
            format_guid(&INTERNAL_CONTAINER_GUID)
        );
        assert_eq!(
            groups[0].value(HARDWARE_IDS).unwrap(),
            value(&member, HARDWARE_IDS, false)
        );
    }
}
