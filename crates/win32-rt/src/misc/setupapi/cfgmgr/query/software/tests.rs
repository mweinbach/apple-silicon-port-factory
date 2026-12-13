use super::*;
use std::ptr::{null, null_mut};
use std::sync::mpsc;

fn request(instance: &str) -> Request {
    let id = to_wide_z(instance);
    let description = to_wide_z("Guest software metadata");
    let hardware = to_wide_z("SWD\\Sensor\0");
    let info = input::Info {
        size: 72,
        id: id.as_ptr() as usize,
        description: description.as_ptr() as usize,
        hardware: hardware.as_ptr() as usize,
        ..Default::default()
    };
    unsafe {
        input::capture(
            to_wide_z("TestEnumeration").as_ptr(),
            to_wide_z(ROOT_ID).as_ptr(),
            (&info as *const input::Info).cast(),
            0,
            null(),
        )
        .unwrap()
    }
}

#[test]
fn ordinary_token_and_bad_version_cannot_publish_or_invoke() {
    unsafe {
        let text = to_wide_z("Test");
        let parent = to_wide_z(ROOT_ID);
        let mut raw = [0u8; 73];
        let ptr = raw.as_mut_ptr().add(1);
        let mut h = 0x55usize as HANDLE;
        let call = |h: &mut HANDLE| {
            SwDeviceCreate(
                text.as_ptr(),
                parent.as_ptr(),
                ptr,
                0,
                null(),
                ready as *const c_void,
                NULL,
                h,
            )
        };
        assert_eq!(call(&mut h), E_INVALIDARG);
        ptr.cast::<u32>().write_unaligned(72);
        ptr.add(8)
            .cast::<usize>()
            .write_unaligned(text.as_ptr() as usize);
        assert_eq!(call(&mut h), ACCESS_DENIED);
        assert_eq!(h as usize, 0x55);
        assert!(local::by_id(r"SWD\Test\Test").is_none());
        let mut n = 55;
        assert_eq!(SwDeviceGetLifetime(h, &mut n), BAD_HANDLE);
        assert_eq!(n, 55);
        assert_eq!(SwDeviceSetLifetime(h, 2), E_INVALIDARG);
        assert_eq!(SwDevicePropertySet(h, 1, null()), E_INVALIDARG);
        SwDeviceClose(h);
    }
}

#[test]
fn internal_software_enumerator_preserves_phantoms_and_owns_its_interfaces() {
    unsafe {
        let key = ([0xa6; 16], 42);
        let token = publish(request("Local")).unwrap();
        assert_eq!(publish(request("Local")), Err(EXISTS));
        let h = token as HANDLE;
        let id = r"SWD\TestEnumeration\Local";
        let device = local::by_id(id).unwrap();
        let inst = device.dev_inst();
        assert!(device_ids(&device, false)
            .iter()
            .any(|id| id == r"SWD\Sensor"));
        assert!(device_ids(&device, true)
            .iter()
            .any(|id| id == r"SWD\Generic"));
        let mut lifetime = 9;
        assert_eq!(SwDeviceGetLifetime(h, &mut lifetime), S_OK);
        assert_eq!(lifetime, 0);
        let mut data = 12u32.to_le_bytes();
        let p = Property {
            key: Composite::system(key),
            ty: DEVPROP_TYPE_UINT32,
            size: 4,
            data: data.as_mut_ptr() as usize,
        };
        assert_eq!(
            SwDevicePropertySet(h, 1, (&p as *const Property).cast()),
            S_OK
        );
        data[0] = 23;
        let mut rejected = [p, p];
        rejected[1].key = Composite::system(DEVNODE_STATUS);
        assert_eq!(
            SwDevicePropertySet(h, 2, rejected.as_ptr().cast()),
            ACCESS_DENIED
        );
        assert_eq!(value(&device, key, false).unwrap().1, 12u32.to_le_bytes());
        let mut link = null_mut();
        assert_eq!(
            SwDeviceInterfaceRegister(h, [0x44u8; 16].as_ptr(), null(), 0, null(), TRUE, &mut link),
            S_OK
        );
        let name = u16::input(link).unwrap();
        let endpoint = local::by_path(&name).unwrap();
        assert!(endpoint.interface_active());
        assert_eq!(
            SwDeviceInterfacePropertySet(h, link, 1, (&p as *const Property).cast()),
            S_OK
        );
        assert_eq!(value(&endpoint, key, true).unwrap().1, data);
        assert_eq!(SwDeviceInterfaceSetState(h, link, FALSE), S_OK);
        assert!(!endpoint.interface_active());
        assert_eq!(SwDeviceInterfaceSetState(h, link, TRUE), S_OK);
        assert_eq!(SwDeviceSetLifetime(h, 1), S_OK);
        SwDeviceClose(h);
        assert!(endpoint.interface_active());
        assert_eq!(SwDeviceGetLifetime(h, &mut lifetime), BAD_HANDLE);
        let again = publish(request("Local")).unwrap() as HANDLE;
        assert_eq!(SwDeviceGetLifetime(again, &mut lifetime), S_OK);
        assert_eq!(lifetime, 1);
        assert_eq!(SwDeviceSetLifetime(again, 0), S_OK);
        SwDeviceClose(again);
        assert!(!endpoint.interface_active());
        assert_eq!(node_status(Some(&device)).1, 0x2d);
        assert_eq!(value(&device, key, false).unwrap().1, 12u32.to_le_bytes());
        assert_eq!(u16::input(link).as_deref(), Some(name.as_str()));
        SwMemFree(link.cast());
        assert!(!state()
            .lock()
            .unwrap()
            .allocations
            .contains_key(&(link as usize)));
        assert_eq!(CM_Uninstall_DevNode(inst, 0), CR_SUCCESS);
        assert!(local::by_id(id).is_none());
    }
}

type Report = (usize, HRESULT, String, u32);

unsafe extern "win64" fn ready(
    h: HANDLE,
    status: HRESULT,
    ctx: *mut c_void,
    name: LPCWSTR,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    if ctx.is_null() {
        return 0;
    }
    let sender = Box::from_raw(ctx.cast::<mpsc::Sender<Report>>());
    let id = u16::input(name).unwrap_or_default();
    let installed = local::by_id(&id).map_or(0, |d| d.dev_inst());
    SwDeviceClose(h);
    let _ = sender.send((h as usize, status, id, installed));
    0
}

#[test]
fn callback_can_reenter_and_close_its_own_handle() {
    let (sender, receiver) = mpsc::channel::<Report>();
    let callback = Callback::retain(ready as *const () as usize).unwrap();
    let req = request("Completion");
    let expected = req.id.clone();
    let context = Box::into_raw(Box::new(sender)) as usize;
    let token = begin(req, callback, context).unwrap();
    let (handle, status, path, inst) = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    assert_eq!((token, S_OK, expected), (handle, status, path));
    assert_ne!(inst, 0);
    assert_eq!(SwDeviceSetLifetime(token as HANDLE, 1), BAD_HANDLE);
    assert_eq!(unsafe { CM_Uninstall_DevNode(inst, 0) }, CR_SUCCESS);
}
