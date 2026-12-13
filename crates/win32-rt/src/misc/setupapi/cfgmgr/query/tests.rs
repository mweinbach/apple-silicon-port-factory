use super::*;
use std::ptr::null_mut;

const UNKNOWN: Key = ([0x49; 16], 1234);

pub(super) fn operand(op: u32, key: Key, kind: u32, bytes: &[u8]) -> [u8; 56] {
    let mut raw = [0u8; 56];
    raw[..4].copy_from_slice(&op.to_le_bytes());
    raw[8..24].copy_from_slice(&key.0);
    raw[24..28].copy_from_slice(&key.1.to_le_bytes());
    raw[40..44].copy_from_slice(&kind.to_le_bytes());
    raw[44..48].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    if !bytes.is_empty() {
        raw[48..].copy_from_slice(&(bytes.as_ptr() as usize).to_le_bytes());
    }
    raw
}

fn logical(op: u32) -> [u8; 56] {
    operand(op, UNKNOWN, 0, &[])
}

unsafe fn data<'a>(item: *const u8) -> &'a [u8] {
    let len = item.add(36).cast::<u32>().read_unaligned();
    let ptr = item.add(40).cast::<*const u8>().read_unaligned();
    if len == 0 {
        assert!(ptr.is_null());
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len as usize)
    }
}

#[test]
fn cfgmgr_routes_dev_queries_and_validates_before_changing_outputs() {
    unsafe {
        let get: unsafe extern "win64" fn(
            u32,
            u32,
            u32,
            *const u8,
            u32,
            *const u8,
            *mut u32,
            *mut *const u8,
        ) -> HRESULT = DevGetObjects;
        for (name, ptr) in [
            ("DevGetObjects", get as *const ()),
            ("DevGetObjectsEx", DevGetObjectsEx as *const ()),
            (
                "DevGetObjectProperties",
                DevGetObjectProperties as *const (),
            ),
            (
                "DevGetObjectPropertiesEx",
                DevGetObjectPropertiesEx as *const (),
            ),
            ("DevFindProperty", DevFindProperty as *const ()),
            ("DevFreeObjects", DevFreeObjects as *const ()),
            (
                "DevFreeObjectProperties",
                DevFreeObjectProperties as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("cfgmgr32.dll", name), Some(ptr));
        }
        let mut n = u32::MAX;
        let mut ptr = std::ptr::dangling::<u8>();
        let key = Composite::system(ENABLED);
        let k = (&key as *const Composite).cast();
        assert_eq!(
            get(INTERFACE, 1, 0, null(), 0, null(), &mut n, &mut ptr),
            E_INVALIDARG
        );
        assert_eq!(
            get(INTERFACE, ALL_PROPERTIES, 1, k, 0, null(), &mut n, &mut ptr),
            E_INVALIDARG
        );
        assert_eq!(
            get(INTERFACE, 0, 0, k, 0, null(), &mut n, &mut ptr),
            E_INVALIDARG
        );
        assert_eq!(
            DevGetObjectsEx(INTERFACE, 0, 0, null(), 0, null(), 1, k, &mut n, &mut ptr),
            E_INVALIDARG
        );
        for invalid in [
            vec![logical(0x00100000)],
            vec![logical(0x00100000), logical(0x00200000)],
            vec![logical(0x00100000), logical(0), logical(0x00400000)],
            vec![logical(0x00400000)],
            vec![logical(0xdeadbeef)],
            vec![logical(0), operand(2, ENABLED, 17, &[])],
        ] {
            assert_eq!(
                get(
                    INTERFACE,
                    0,
                    0,
                    null(),
                    invalid.len() as u32,
                    invalid.as_ptr().cast(),
                    &mut n,
                    &mut ptr
                ),
                E_INVALIDARG
            );
        }
        assert_eq!(n, u32::MAX);
        assert_eq!(ptr, std::ptr::dangling());
        assert_eq!(
            get(0xdeadbeef, 0, 0, null(), 0, null(), &mut n, &mut ptr),
            S_OK
        );
        assert!(ptr.is_null() && n == 0);
        assert_eq!(
            DevGetObjectProperties(0, null(), 0, 1, null(), null_mut(), null_mut()),
            FILE_NOT_FOUND
        );
        assert_eq!(
            DevGetObjectProperties(
                INTERFACE,
                to_wide_z("absent").as_ptr(),
                0,
                0,
                null(),
                null_mut(),
                null_mut()
            ),
            FILE_NOT_FOUND
        );
        assert_eq!(
            DevGetObjectProperties(INTERFACE, null(), 0, 0, null(), null_mut(), null_mut()),
            E_INVALIDARG
        );
    }
}

#[test]
fn interface_query_filters_unrequested_keys_and_preserves_duplicate_empty_properties() {
    unsafe {
        let mut requested = [0u8; 1 + 4 * 32];
        let k = requested.as_mut_ptr().add(1);
        for (i, key) in [INSTANCE_ID, UNKNOWN, INSTANCE_ID, ENABLED]
            .into_iter()
            .enumerate()
        {
            k.add(32 * i)
                .cast::<Composite>()
                .write_unaligned(Composite::system(key));
        }
        // DEVPROP_STORE_USER is independent of the system store.
        *k.add(3 * 32 + 20) = 1;
        let enabled = [0xffu8];
        let filters = [
            operand(2, ENABLED, 17, &enabled),
            logical(0x00300000), // OR
            operand(1, UNKNOWN, 0, &[]),
            operand(2, INTERFACE_CLASS, 13, &GUID_DEVINTERFACE_DISPLAY_ADAPTER),
            logical(0x00400000),
        ];
        let mut raw = [0xcc; 1 + 5 * 56];
        raw[1..].copy_from_slice(filters.as_flattened());
        let mut n = [0xcc; 6];
        let mut result = [0xcc; 10];
        let n_ptr = n.as_mut_ptr().add(1).cast::<u32>();
        let obj_ptr = result.as_mut_ptr().add(1).cast::<*const u8>();
        assert_eq!(
            DevGetObjectsEx(
                INTERFACE,
                LOCALIZE,
                4,
                k,
                5,
                raw.as_ptr().add(1),
                0,
                null(),
                n_ptr,
                obj_ptr
            ),
            S_OK
        );
        assert_eq!(n_ptr.read_unaligned(), 1);
        let objects = obj_ptr.read_unaligned();
        assert_eq!((n[0], n[5], result[0], result[9]), (0xcc, 0xcc, 0xcc, 0xcc));
        assert!(output::owns(false, 1, objects));
        let gpu = primary_display_adapter();
        assert_eq!(objects.cast::<u32>().read_unaligned(), INTERFACE);
        let id = objects.add(8).cast::<LPCWSTR>().read_unaligned();
        assert_eq!(crate::strings::from_wide(id), gpu.interface_path);
        assert_eq!(objects.add(16).cast::<u32>().read_unaligned(), 4);
        let props = objects.add(24).cast::<*const u8>().read_unaligned();
        assert_eq!(DevFindProperty(k, 0, null(), 4, props), props);
        assert_eq!(data(props), wide_bytes(&format!("{}\0", gpu.instance_id)));
        assert_eq!(data(props.add(96)), data(props));
        assert_eq!(
            DevFindProperty(k.add(32), 0, null(), 4, props),
            props.add(48)
        );
        assert!(data(props.add(48)).is_empty());
        assert!(data(props.add(144)).is_empty());
        assert!(DevFindProperty(k.add(96), 0, null(), 4, props).is_null());

        let mut len = 0;
        let mut all = null();
        assert_eq!(
            DevGetObjectPropertiesEx(
                INTERFACE,
                id,
                ALL_PROPERTIES,
                0,
                null(),
                0,
                null(),
                &mut len,
                &mut all
            ),
            S_OK
        );
        assert!(len >= 4);
        assert_eq!(
            data(DevFindProperty(k.add(96), 0, null(), len, all)),
            enabled
        );
        assert!(output::owns(true, len, all));
        DevFreeObjectProperties(4, props);
        DevFreeObjects(2, objects);
        assert!(output::owns(false, 1, objects));
        DevFreeObjects(1, objects);
        assert!(!output::owns(false, 1, objects));
        // The other query owns a completely independent copy.
        assert_eq!(
            data(DevFindProperty(k, 0, null(), len, all)),
            wide_bytes(&format!("{}\0", gpu.instance_id))
        );
        DevFreeObjectProperties(len, all);
        assert!(!output::owns(true, len, all));
        DevFreeObjectProperties(0, null());
    }
}

#[test]
fn device_query_matches_hardware_list_without_projecting_it() {
    unsafe {
        let gpu = primary_display_adapter();
        let id = wide_bytes(&format!("{}\0", gpu.pci_id.to_ascii_lowercase()));
        let filters = [
            operand(0x21000, (DEVICE, 3), DEVPROP_TYPE_STRING, &id),
            logical(0x00500000), // NOT
            operand(1, UNKNOWN, 0, &[]),
            logical(0x00600000),
        ];
        let mut n = 0;
        let mut output = null();
        assert_eq!(
            DevGetObjects(
                DEVICE_NODE,
                0,
                0,
                null(),
                4,
                filters.as_ptr().cast(),
                &mut n,
                &mut output
            ),
            S_OK
        );
        assert_eq!(n, 1);
        let obj = output.cast::<Object>().read_unaligned();
        assert_eq!(obj.count, 0);
        assert_eq!(obj.properties, 0);
        let actual = crate::strings::from_wide(obj.id as LPCWSTR);
        assert_eq!(actual, gpu.instance_id);
        let mut props = null();
        let mut count = 0;
        let key = Composite::system(NAME);
        assert_eq!(
            DevGetObjectProperties(
                DEVICE_NODE,
                obj.id as LPCWSTR,
                0,
                1,
                (&key as *const Composite).cast(),
                &mut count,
                &mut props
            ),
            S_OK
        );
        assert_eq!(count, 1);
        assert_eq!(data(props), wide_bytes(&format!("{}\0", gpu.name)));
        DevFreeObjectProperties(count, props);
        DevFreeObjects(n, output);
    }
}

#[test]
fn find_property_in_a_borrowed_unaligned_array_honors_locale_and_store() {
    unsafe {
        let en = to_wide_z("en-US");
        let mut raw = [0u8; 49];
        let p = raw.as_mut_ptr().add(1);
        let mut key = Composite::system(ENABLED);
        key.store = 1;
        key.locale = en.as_ptr() as usize;
        p.cast::<Composite>().write_unaligned(key);
        assert_eq!(DevFindProperty(p, 1, to_wide_z("EN-us").as_ptr(), 1, p), p);
        assert!(DevFindProperty(p, 0, en.as_ptr(), 1, p).is_null());
        assert!(DevFindProperty(p, 1, null(), 1, p).is_null());
        assert!(DevFindProperty(p, 1, en.as_ptr(), 0, p).is_null());
        assert!(DevFindProperty(p, 1, std::ptr::dangling(), 1, p).is_null());
        key.locale = 1;
        p.cast::<Composite>().write_unaligned(key);
        assert!(DevFindProperty(p, 1, en.as_ptr(), 1, p).is_null());
        let mut count = u32::MAX;
        let mut result = null();
        assert_eq!(
            DevGetObjectProperties(
                DEVICE_NODE,
                std::ptr::dangling(),
                0,
                0,
                null(),
                &mut count,
                &mut result
            ),
            E_INVALIDARG
        );
        assert_eq!(count, u32::MAX);
    }
}

#[test]
fn association_endpoint_requests_cannot_fall_back_to_device_rows() {
    unsafe {
        let mut count = u32::MAX;
        let mut objects = std::ptr::dangling::<u8>();
        assert_eq!(
            DevGetObjects(5, 0, 0, null(), 0, null(), &mut count, &mut objects),
            E_NOTIMPL
        );
        assert_eq!(count, 0);
        assert!(objects.is_null());
        let id = to_wide_z(&primary_display_adapter().instance_id);
        assert_eq!(
            DevGetObjectProperties(
                5,
                id.as_ptr(),
                ALL_PROPERTIES,
                0,
                null(),
                &mut count,
                &mut objects
            ),
            E_NOTIMPL
        );
        assert_eq!(count, 0);
        assert!(objects.is_null());
    }
}

#[test]
fn class_queries_share_cm_guids_and_registered_properties_without_instance_data() {
    unsafe {
        let wanted = [Composite::system(NAME), Composite::system(INSTANCE_ID)];
        let display = wide_bytes("Display\0");
        let filter = operand(2, CLASS_NAME, DEVPROP_TYPE_STRING, &display);
        let (mut count, mut list) = (0, null());
        assert_eq!(
            DevGetObjects(
                SETUP_CLASS,
                0,
                2,
                wanted.as_ptr().cast(),
                1,
                filter.as_ptr(),
                &mut count,
                &mut list,
            ),
            S_OK
        );
        assert_eq!(count, 1);
        let object = list.cast::<Object>().read_unaligned();
        let id = crate::strings::from_wide(object.id as LPCWSTR);
        assert!(id.eq_ignore_ascii_case("{4d36e968-e325-11ce-bfc1-08002be10318}"));
        assert_eq!((object.kind, object.count), (SETUP_CLASS, 2));
        let props = object.properties as *const u8;
        assert_eq!(data(props), wide_bytes("Display adapters\0"));
        assert!(data(props.add(48)).is_empty());
        DevFreeObjects(count, list);

        let (mut n, mut values) = (0, null());
        let id = to_wide_z(&id.to_ascii_lowercase());
        assert_eq!(
            DevGetObjectProperties(
                SETUP_CLASS,
                id.as_ptr(),
                ALL_PROPERTIES,
                0,
                null(),
                &mut n,
                &mut values
            ),
            S_OK
        );
        let key = Composite::system(CLASS_NAME);
        let item = DevFindProperty((&key as *const Composite).cast(), 0, null(), n, values);
        assert!(!item.is_null());
        assert_eq!(data(item), display);
        DevFreeObjectProperties(n, values);
        assert_eq!(
            DevGetObjectProperties(
                INTERFACE_CLASS_OBJECT,
                id.as_ptr(),
                ALL_PROPERTIES,
                0,
                null(),
                &mut n,
                &mut values
            ),
            FILE_NOT_FOUND
        );

        assert_eq!(
            DevGetObjects(
                INTERFACE_CLASS_OBJECT,
                0,
                1,
                wanted.as_ptr().add(1).cast(),
                0,
                null(),
                &mut count,
                &mut list,
            ),
            S_OK
        );
        assert_eq!(count as usize, INTERFACES.len());
        for i in 0..count {
            let object = list.cast::<Object>().add(i as usize).read_unaligned();
            let mut guid = GUID::new(0, 0, 0, [0; 8]);
            assert_eq!(
                CM_Enumerate_Classes(i, (&mut guid as *mut GUID).cast(), 1),
                CR_SUCCESS
            );
            assert_eq!(object.kind, INTERFACE_CLASS_OBJECT);
            assert_eq!(
                crate::strings::from_wide(object.id as LPCWSTR),
                format_guid(&guid)
            );
            assert_eq!(object.count, 1);
            assert!(data(object.properties as *const u8).is_empty());
        }
        DevFreeObjects(count, list);
    }
}

#[test]
fn container_queries_preserve_identity_and_project_only_member_metadata() {
    unsafe {
        let connected = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 55);
        let local = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 70);
        let filter = operand(2, local, DEVPROP_TYPE_BOOLEAN, &[0xff]);
        let fields = [
            Composite::system(connected),
            Composite::system(local),
            Composite::system(INSTANCE_ID),
        ];
        let (mut n, mut list) = (0, null());
        assert_eq!(
            DevGetObjects(
                CONTAINER,
                0,
                3,
                fields.as_ptr().cast(),
                1,
                filter.as_ptr(),
                &mut n,
                &mut list
            ),
            S_OK
        );
        assert_eq!(n, 1);
        let object = list.cast::<Object>().read_unaligned();
        assert_eq!((object.kind, object.count), (CONTAINER, 3));
        let id = crate::strings::from_wide(object.id as LPCWSTR);
        assert_eq!(id, format_guid(&INTERNAL_CONTAINER_GUID));
        let props = object.properties as *const u8;
        assert_eq!(data(props), &[0xff]);
        assert_eq!(data(props.add(48)), &[0xff]);
        assert!(data(props.add(96)).is_empty());
        DevFreeObjects(n, list);

        let mut count = 0;
        let mut properties = null();
        let lower = to_wide_z(&id.to_ascii_lowercase());
        assert_eq!(
            DevGetObjectProperties(
                CONTAINER_DISPLAY,
                lower.as_ptr(),
                ALL_PROPERTIES,
                0,
                null(),
                &mut count,
                &mut properties
            ),
            S_OK
        );
        let find = |key| {
            let key = Composite::system(key);
            DevFindProperty(
                (&key as *const Composite).cast(),
                0,
                null(),
                count,
                properties,
            )
        };
        let problem = find((DEVPKEY_DEVICE_INSTANCEID_FMTID, 83));
        assert!(!problem.is_null());
        assert_eq!(data(problem), &[0]);
        let hardware = find((DEVICE, 3));
        assert!(!hardware.is_null());
        let gpu = DevEntry::Display(primary_display_adapter());
        assert_eq!(data(hardware), value(&gpu, (DEVICE, 3), false).unwrap().1);
        assert!(find((DEVICE, 4)).is_null());
        assert!(find(NAME).is_null());
        DevFreeObjectProperties(count, properties);
        assert_eq!(
            DevGetObjectProperties(
                CONTAINER_DISPLAY,
                to_wide_z(&gpu.instance_id()).as_ptr(),
                ALL_PROPERTIES,
                0,
                null(),
                &mut count,
                &mut properties
            ),
            FILE_NOT_FOUND
        );
    }
}
