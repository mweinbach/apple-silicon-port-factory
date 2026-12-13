use super::*;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);

struct Message {
    token: usize,
    thread: ThreadId,
    action: u32,
    state_or_type: u32,
    id: String,
    fields: Vec<(Key, Value)>,
}

struct Context {
    sender: Sender<Message>,
    close_on_add: bool,
    release: Mutex<Option<Receiver<()>>>,
}

unsafe extern "win64" fn callback(
    token: u64,
    context: u64,
    action: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    let ctx = &*(context as *const Context);
    let action = (action as *const Action).read_unaligned();
    let obj = action.payload;
    let mut id = String::new();
    let mut fields = Vec::new();
    if action.action != 0 {
        id = crate::strings::from_wide(obj.id as LPCWSTR);
        for i in 0..obj.count as usize {
            let prop = (obj.properties as *const Property).add(i).read_unaligned();
            let data = if prop.size == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(prop.data as *const u8, prop.size as usize).to_vec()
            };
            fields.push((prop.key.key(), (prop.ty, data)));
        }
    }
    if ctx.close_on_add && action.action == ADD {
        DevCloseObjectQuery(token as HANDLE);
    }
    let _ = ctx.sender.send(Message {
        token: token as usize,
        thread: std::thread::current().id(),
        action: action.action,
        state_or_type: obj.kind,
        id,
        fields,
    });
    if let Some(rx) = ctx.release.lock().unwrap().take() {
        let _ = rx.recv_timeout(WAIT);
    }
    0
}

struct Watch {
    token: usize,
    receiver: Receiver<Message>,
    _context: Box<Context>,
}

impl Watch {
    fn new(
        close_on_add: bool,
        release: Option<Receiver<()>>,
        start: impl FnOnce(usize, *mut c_void, *mut HANDLE) -> HRESULT,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let mut context = Box::new(Context {
            sender,
            close_on_add,
            release: Mutex::new(release),
        });
        let mut slot = [0xccu8; 10];
        let output = unsafe { slot.as_mut_ptr().add(1).cast::<HANDLE>() };
        assert_eq!(
            start(
                callback as *const () as usize,
                (&mut *context as *mut Context).cast(),
                output
            ),
            S_OK
        );
        let token = unsafe { output.read_unaligned() as usize };
        assert_ne!(token, 0);
        assert_eq!((slot[0], slot[9]), (0xcc, 0xcc));
        Self {
            token,
            receiver,
            _context: context,
        }
    }

    fn next(&self, action: u32, state_or_type: u32) -> Message {
        let msg = self.receiver.recv_timeout(WAIT).unwrap();
        assert_eq!(
            (msg.token, msg.action, msg.state_or_type),
            (self.token, action, state_or_type)
        );
        assert_ne!(msg.thread, std::thread::current().id());
        msg
    }

    fn close(&self) {
        DevCloseObjectQuery(self.token as HANDLE);
    }

    fn finished(&self) {
        let control = active().lock().unwrap().get(&self.token).cloned();
        if let Some(control) = control {
            let (state, _) = control
                .complete
                .wait_timeout_while(control.state.lock().unwrap(), WAIT, |state| !state.done)
                .unwrap();
            assert!(state.done);
        }
        assert!(self.receiver.try_recv().is_err());
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.close();
        // Do not release the callback context before even the async close
        // callback has returned, including on a failed assertion.
        let control = active().lock().unwrap().get(&self.token).cloned();
        if let Some(control) = control {
            let mut state = control.state.lock().unwrap();
            while !state.done {
                state = control.complete.wait(state).unwrap();
            }
        }
    }
}

#[test]
fn scoped_queries_copy_input_and_allow_async_close_from_a_callback() {
    unsafe {
        for (name, ptr) in [
            ("DevCreateObjectQuery", DevCreateObjectQuery as *const ()),
            (
                "DevCreateObjectQueryEx",
                DevCreateObjectQueryEx as *const (),
            ),
            (
                "DevCreateObjectQueryFromId",
                DevCreateObjectQueryFromId as *const (),
            ),
            (
                "DevCreateObjectQueryFromIdEx",
                DevCreateObjectQueryFromIdEx as *const (),
            ),
            (
                "DevCreateObjectQueryFromIds",
                DevCreateObjectQueryFromIds as *const (),
            ),
            (
                "DevCreateObjectQueryFromIdsEx",
                DevCreateObjectQueryFromIdsEx as *const (),
            ),
            ("DevCloseObjectQuery", DevCloseObjectQuery as *const ()),
        ] {
            assert_eq!(crate::lookup("cfgmgr32.dll", name), Some(ptr));
        }
        let mut out = std::ptr::dangling_mut();
        let cb = callback as *const () as usize;
        assert_eq!(
            DevCreateObjectQuery(INTERFACE, 0, 0, null(), 0, null(), 0, null_mut(), &mut out),
            E_INVALIDARG
        );
        assert!(out.is_null());
        assert_eq!(
            DevCreateObjectQueryEx(
                INTERFACE,
                0,
                0,
                null(),
                0,
                null(),
                1,
                null(),
                cb,
                null_mut(),
                &mut out
            ),
            E_INVALIDARG
        );
        assert_eq!(
            DevCreateObjectQueryFromIds(
                DEVICE_NODE,
                null(),
                0,
                0,
                null(),
                0,
                null(),
                cb,
                null_mut(),
                &mut out
            ),
            E_INVALIDARG
        );
        assert!(out.is_null());
        let gpu = primary_display_adapter();
        let watch = Watch::new(false, None, |cb, ctx, h| {
            let id = gpu.instance_id.to_ascii_lowercase();
            let ids = to_wide_z(&format!("{id}\0MISSING\0{id}\0"));
            let key = Composite::system(NAME);
            DevCreateObjectQueryFromIdsEx(
                DEVICE_NODE,
                ids.as_ptr(),
                ASYNC_CLOSE,
                1,
                (&key as *const Composite).cast(),
                0,
                null(),
                0,
                null(),
                cb,
                ctx,
                h,
            )
        });
        let msg = watch.next(ADD, DEVICE_NODE);
        assert_eq!(msg.id, gpu.instance_id);
        assert_eq!(
            msg.fields,
            vec![(
                NAME,
                (DEVPROP_TYPE_STRING, wide_bytes(&format!("{}\0", gpu.name)))
            )]
        );
        watch.next(0, ENUM_COMPLETED);
        watch.close();
        watch.next(0, CLOSED);
        watch.finished();

        let watch = Watch::new(true, None, |cb, ctx, h| {
            DevCreateObjectQueryFromIdEx(
                INTERFACE,
                to_wide_z(&gpu.interface_path).as_ptr(),
                ASYNC_CLOSE,
                0,
                null(),
                0,
                null(),
                0,
                null(),
                cb,
                ctx,
                h,
            )
        });
        assert_eq!(watch.next(ADD, INTERFACE).id, gpu.interface_path);
        watch.next(0, CLOSED);
        watch.finished();
    }
}

#[test]
fn synchronous_close_waits_for_an_active_callback_and_stops_delivery() {
    let (release, wait) = mpsc::channel();
    let watch = Watch::new(false, Some(wait), |cb, ctx, h| unsafe {
        DevCreateObjectQuery(INTERFACE, 0, 0, null(), 0, null(), cb, ctx, h)
    });
    watch.next(ADD, INTERFACE);
    let token = watch.token;
    let control = active().lock().unwrap().get(&token).unwrap().clone();
    let (done, result) = mpsc::channel();
    let other = std::thread::spawn(move || {
        DevCloseObjectQuery(token as HANDLE);
        let _ = done.send(());
    });
    let deadline = Instant::now() + WAIT;
    while !control.state.lock().unwrap().closing {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(result.try_recv().is_err());
    release.send(()).unwrap();
    result.recv_timeout(WAIT).unwrap();
    other.join().unwrap();
    watch.finished();
    assert!(!active().lock().unwrap().contains_key(&token));
}

#[test]
fn updates_project_changed_values_and_filter_membership_only() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let gpu = primary_display_adapter();
    let id = to_wide_z(&gpu.instance_id);
    let custom = Composite::system(([0x79; 16], devices::new_cookie() as u32 | 2));
    let key = (&custom as *const Composite).cast::<u8>();
    let updates = Watch::new(false, None, |cb, ctx, h| unsafe {
        let keys = [Composite::system(INSTANCE_ID), custom];
        DevCreateObjectQueryFromId(
            DEVICE_NODE,
            id.as_ptr(),
            UPDATE | ASYNC_CLOSE,
            2,
            keys.as_ptr().cast(),
            0,
            null(),
            cb,
            ctx,
            h,
        )
    });
    let fields = updates.next(ADD, DEVICE_NODE).fields;
    assert_eq!(fields[1], (custom.key(), (0, vec![])));
    updates.next(0, ENUM_COMPLETED);
    let membership = Watch::new(false, None, |cb, ctx, h| unsafe {
        let mut filter = [0u8; 56];
        filter[0] = 1; // DEVPROP_OPERATOR_EXISTS
        filter
            .as_mut_ptr()
            .add(8)
            .cast::<Composite>()
            .write_unaligned(custom);
        DevCreateObjectQueryEx(
            DEVICE_NODE,
            UPDATE,
            0,
            null(),
            1,
            filter.as_ptr(),
            0,
            null(),
            cb,
            ctx,
            h,
        )
    });
    membership.next(0, ENUM_COMPLETED);
    let set = |n: u32| unsafe {
        assert_eq!(
            CM_Set_DevNode_PropertyW(
                DISPLAY_DEVINST,
                key,
                DEVPROP_TYPE_UINT32,
                n.to_le_bytes().as_ptr(),
                4,
                0
            ),
            CR_SUCCESS
        );
    };
    set(7);
    assert_eq!(membership.next(ADD, DEVICE_NODE).id, gpu.instance_id);
    assert_eq!(
        updates.next(CHANGE, DEVICE_NODE).fields,
        vec![(
            custom.key(),
            (DEVPROP_TYPE_UINT32, 7u32.to_le_bytes().to_vec())
        )]
    );
    set(9);
    assert_eq!(
        updates.next(CHANGE, DEVICE_NODE).fields,
        vec![(
            custom.key(),
            (DEVPROP_TYPE_UINT32, 9u32.to_le_bytes().to_vec())
        )]
    );
    unsafe {
        assert_eq!(
            CM_Set_DevNode_PropertyW(DISPLAY_DEVINST, key, 0, null(), 0, 0),
            CR_SUCCESS
        );
    }
    assert_eq!(membership.next(REMOVE, DEVICE_NODE).id, gpu.instance_id);
    assert_eq!(
        updates.next(CHANGE, DEVICE_NODE).fields,
        vec![(custom.key(), (0, vec![]))]
    );
    membership.close();
    membership.finished();
    updates.close();
    updates.next(0, CLOSED);
    updates.finished();
}

#[test]
fn class_subscription_selects_only_the_named_registration() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let id = "{745a17a0-74d3-11d0-b6fe-00a0c90f57da}";
    let watch = Watch::new(false, None, |callback, context, handle| unsafe {
        let key = Composite::system(CLASS_NAME);
        DevCreateObjectQueryFromId(
            SETUP_CLASS,
            to_wide_z(id).as_ptr(),
            UPDATE | ASYNC_CLOSE,
            1,
            (&key as *const Composite).cast(),
            0,
            null(),
            callback,
            context,
            handle,
        )
    });
    let row = watch.next(ADD, SETUP_CLASS);
    assert!(row.id.eq_ignore_ascii_case(id));
    assert_eq!(
        row.fields,
        vec![(CLASS_NAME, (DEVPROP_TYPE_STRING, wide_bytes("HIDClass\0")))]
    );
    watch.next(0, ENUM_COMPLETED);
    watch.close();
    watch.next(0, CLOSED);
    watch.finished();
}

#[test]
fn hid_updates_come_from_the_shared_backend_without_a_cm_registration() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _backend = hid::tests::preserve_backend();
    let watcher = Watch::new(false, None, |cb, ctx, h| unsafe {
        let filter = super::super::tests::operand(2, INTERFACE_CLASS, 13, &GUID_DEVINTERFACE_HID);
        DevCreateObjectQuery(INTERFACE, UPDATE, 0, null(), 1, filter.as_ptr(), cb, ctx, h)
    });
    for _ in 0..hid::devices().len() {
        watcher.next(ADD, INTERFACE);
    }
    watcher.next(0, ENUM_COMPLETED);
    const ID: u64 = 0xd5_1102;
    struct DeviceGuard;
    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            hid::device_removed(ID);
        }
    }
    hid::tests::install_fake_dualsense(ID);
    let remove = DeviceGuard;
    let dev = hid::devices()
        .into_iter()
        .find(|dev| dev.desc.id == ID)
        .unwrap();
    assert_eq!(watcher.next(ADD, INTERFACE).id, dev.path);
    let entry = device(dev.inst).unwrap();
    let id = format_guid(&device_container_guid(&entry).unwrap());
    let query = unsafe { Query::read(CONTAINER, 0, 0, null(), 0, null(), 0, null()) }.unwrap();
    let snapshot = query.lookup(&id).unwrap();
    let problem = (DEVPKEY_DEVICE_INSTANCEID_FMTID, 83);
    assert_eq!(
        snapshot.value(problem),
        Ok(Some((DEVPROP_TYPE_BOOLEAN, vec![0])))
    );
    let container = Watch::new(false, None, |cb, ctx, h| unsafe {
        let local = Composite::system((DEVPKEY_DEVICE_INSTANCEID_FMTID, 70));
        DevCreateObjectQueryFromId(
            CONTAINER_DISPLAY,
            to_wide_z(&id).as_ptr(),
            UPDATE,
            1,
            (&local as *const Composite).cast(),
            0,
            null(),
            cb,
            ctx,
            h,
        )
    });
    let added = container.next(ADD, CONTAINER_DISPLAY);
    assert_eq!(added.id, id);
    assert_eq!(added.fields[0].1, (DEVPROP_TYPE_BOOLEAN, vec![0]));
    container.next(0, ENUM_COMPLETED);
    drop(remove);
    // The retained snapshot sees the disconnected devnode's problem. A fresh
    // inventory has no live member under this ID, so it omits the container.
    assert_eq!(
        snapshot.value(problem),
        Ok(Some((DEVPROP_TYPE_BOOLEAN, vec![0xff])))
    );
    assert!(matches!(query.lookup(&id), Err(FILE_NOT_FOUND)));
    assert_eq!(watcher.next(REMOVE, INTERFACE).id, dev.path);
    assert_eq!(container.next(REMOVE, CONTAINER_DISPLAY).id, id);
    container.close();
    container.finished();
    watcher.close();
    watcher.finished();
}
