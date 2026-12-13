//! Device ID relation filters read typed properties of registered devnodes.
//! Based on Wine 12.0-rc2 dlls/cfgmgr32/cfgmgr32.c and include/devpkey.h,
//! Copyright (C) 2023 Mohamad Al-Jaf and 2025 Vibhav Pant. LGPL-2.1-or-later.

use super::*;
use std::collections::HashSet;

// CM_GETIDLIST_FILTER_*RELATIONS to DEVPKEY_Device_*Relations. A device's
// bus, ejection or transport relations cannot be inferred from its parent.
const FILTERS: &[(u32, u32)] = &[
    (0x04, 4),  // Ejection
    (0x08, 5),  // Removal
    (0x10, 6),  // Power
    (0x20, 7),  // Bus
    (0x80, 11), // Transport
];

pub(super) fn is_relation(key: Key) -> bool {
    key.0 == RELATIONS && FILTERS.iter().any(|&(_, pid)| key.1 == pid)
}

fn decode_list(bytes: &[u8]) -> Option<String> {
    let words = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect::<Vec<_>>();
    (bytes.len() % 2 == 0)
        .then(|| String::from_utf16(&words).ok())
        .flatten()
}

pub(super) fn validate(entry: &DevEntry, ty: u32, data: &[u8]) -> bool {
    if ty != DEVPROP_TYPE_STRING_LIST {
        return false;
    }
    let Some(list) = decode_list(data) else {
        return false;
    };
    let nodes = snapshot(true, true);
    let mut ids = nodes
        .iter()
        .map(|node| node.instance_id().to_ascii_lowercase())
        .collect::<HashSet<_>>();
    ids.remove(&entry.instance_id().to_ascii_lowercase()) && valid_targets(&list, ids)
}

// Never use registry data to invent a devnode. Reject stale IDs, duplicates,
// self-relations and embedded empty elements instead of returning a subset.
fn valid_targets(list: &str, mut ids: HashSet<String>) -> bool {
    let Some(values) = list.strip_suffix("\0\0") else {
        return false;
    };
    values
        .split('\0')
        .all(|target| !target.is_empty() && ids.remove(&target.to_ascii_lowercase()))
}

pub(super) fn list(filter: Option<&str>, flag: u32) -> Result<String, u32> {
    let (_, pid) = FILTERS
        .iter()
        .find(|(f, _)| *f == flag)
        .ok_or(CR_INVALID_FLAG)?;
    let entry = filter.and_then(instance_entry).ok_or(CR_NO_SUCH_VALUE)?;
    let (DEVPROP_TYPE_STRING_LIST, bytes) =
        value(&entry, (RELATIONS, *pid), false).ok_or(CR_NO_SUCH_VALUE)?
    else {
        return Err(CR_INVALID_DATA);
    };
    decode_list(&bytes).ok_or(CR_INVALID_DATA)
}

pub(super) fn siblings(entry: &DevEntry) -> Option<Value> {
    let nodes = snapshot(true, true);
    if !nodes.iter().any(|n| n.dev_inst() == entry.dev_inst()) {
        return None;
    }
    let mut list = String::new();
    for node in nodes {
        if node.dev_inst() != entry.dev_inst() {
            list.push_str(&node.instance_id());
            list.push('\0');
        }
    }
    if list.is_empty() {
        return None;
    }
    list.push('\0');
    Some((DEVPROP_TYPE_STRING_LIST, wide_bytes(&list)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_filters_reject_absent_and_unregistered_relation_data() {
        for &(flag, pid) in FILTERS {
            assert!(is_relation((RELATIONS, pid)));
            assert_eq!(list(None, flag), Err(CR_NO_SUCH_VALUE));
            assert_eq!(id_list(Some("INVALID"), flag), Err(CR_NO_SUCH_VALUE));
            assert_eq!(id_list(Some(ROOT_ID), flag), Err(CR_NO_SUCH_VALUE));
            let mut data = [0xccu8; 16];
            let mut count = 100;
            unsafe {
                assert_eq!(
                    CM_Get_Device_ID_List_SizeA(&mut count, b"INVALID\0".as_ptr(), flag),
                    CR_NO_SUCH_VALUE
                );
                assert_eq!(count, 0);
                assert_eq!(
                    CM_Get_Device_ID_ListW(
                        std::ptr::null(),
                        data.as_mut_ptr().add(1).cast(),
                        7,
                        flag
                    ),
                    CR_NO_SUCH_VALUE
                );
                assert_eq!(data, [0xcc; 16]);
            }
        }
        let allowed = HashSet::from(["a".to_owned(), "b".to_owned()]);
        assert!(valid_targets("A\0b\0\0", allowed.clone()));
        for list in ["", "\0\0", "a\0", "a\0A\0\0", "a\0C\0\0", "a\0\0b\0\0"] {
            assert!(!valid_targets(list, allowed.clone()));
        }
        assert_eq!(id_list(None, 0x04 | 0x08), Err(CR_INVALID_FLAG));
        assert!(!is_relation(SIBLINGS));
        assert!(!is_relation(CHILDREN));
    }

    #[test]
    fn sibling_property_tracks_actual_hid_snapshot_membership() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        struct DeviceGuard(u64);
        impl Drop for DeviceGuard {
            fn drop(&mut self) {
                hid::device_removed(self.0);
            }
        }
        const ID: u64 = 0xd5_1149;
        hid::tests::install_fake_dualsense(ID);
        let guard = DeviceGuard(ID);
        let dev = hid::devices()
            .into_iter()
            .find(|d| d.desc.id == ID)
            .unwrap();
        let controller = device(dev.inst).unwrap();
        let gpu = device(DISPLAY_DEVINST).unwrap();
        let (ty, bytes) = value(&gpu, SIBLINGS, false).unwrap();
        assert_eq!(ty, DEVPROP_TYPE_STRING_LIST);
        assert!(validate(&gpu, ty, &bytes));
        let linked_id = controller.instance_id();
        assert!(decode_list(&bytes)
            .unwrap()
            .split('\0')
            .any(|s| s == linked_id));
        assert!(keys(&gpu, false).contains(&SIBLINGS));
        drop(guard);
        assert!(!validate(&gpu, ty, &bytes));
        assert!(value(&controller, SIBLINGS, false).is_none());
    }
}
