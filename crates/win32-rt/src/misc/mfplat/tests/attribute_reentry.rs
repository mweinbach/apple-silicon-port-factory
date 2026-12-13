use super::*;
use crate::com::{com_call_slot, read_guid, register_vtable};
use std::sync::atomic::{AtomicBool, AtomicPtr};

#[repr(C)]
struct Observer {
    vtbl: *const usize,
    refs: AtomicU32,
    target: AtomicPtr<c_void>,
    last_count: AtomicU32,
    clear_on_add: AtomicBool,
}

impl Observer {
    unsafe fn read_count(&self) {
        let mut count = u32::MAX;
        let target = self.target.load(Ordering::Acquire);
        let hr = com_call_slot(target, 30, std::ptr::addr_of_mut!(count) as u64, 0, 0);
        self.last_count
            .store(if hr == S_OK { count } else { u32::MAX }, Ordering::Release);
    }
}

unsafe extern "win64" fn query(
    this: *const Observer,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if read_guid(iid) != Some(IID_IUnknown) {
        out.write_unaligned(std::ptr::null_mut());
        return crate::types::E_NOINTERFACE;
    }
    addref(this);
    out.write_unaligned(this.cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn addref(this: *const Observer) -> u32 {
    let observer = &*this;
    let count = observer.refs.fetch_add(1, Ordering::Relaxed) + 1;
    observer.read_count();
    if observer.clear_on_add.swap(false, Ordering::AcqRel) {
        com_call_slot(observer.target.load(Ordering::Acquire), 20, 0, 0, 0);
    }
    count
}

unsafe extern "win64" fn release(this: *const Observer) -> u32 {
    let observer = &*this;
    observer.read_count();
    observer.refs.fetch_sub(1, Ordering::Release) - 1
}

#[test]
fn callbacks_can_reenter_replace_and_clear_during_attribute_enumeration() {
    unsafe {
        let mut source = std::ptr::null_mut();
        let mut copy = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut source, 2), S_OK);
        assert_eq!(MFCreateAttributes(&mut copy, 2), S_OK);
        let vtbl = register_vtable([
            query as *const () as usize,
            addref as *const () as usize,
            release as *const () as usize,
        ]);
        let observer = Observer {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            target: AtomicPtr::new(source),
            last_count: AtomicU32::new(u32::MAX),
            clear_on_add: AtomicBool::new(false),
        };
        let key = &MF_MT_MAJOR_TYPE as *const Guid as u64;
        let object = std::ptr::addr_of!(observer) as u64;
        assert_eq!(com_call_slot(source, 27, key, object, 0), S_OK);
        assert_eq!(observer.last_count.load(Ordering::Acquire), 0);
        assert_eq!(observer.refs.load(Ordering::Acquire), 2);

        // The observer removes its own entry inside GetItemByIndex's AddRef.
        // The enumerated PROPVARIANT must still transfer one owned reference.
        observer.clear_on_add.store(true, Ordering::Release);
        let mut pv = [0xbbu8; 26];
        let mut id = IID_IUnknown;
        let data = pv.as_mut_ptr().add(1);
        assert_eq!(
            com_call_slot(
                source,
                31,
                0,
                std::ptr::addr_of_mut!(id) as u64,
                data as u64
            ),
            S_OK
        );
        assert_eq!(id, MF_MT_MAJOR_TYPE);
        assert_eq!(data.cast::<u16>().read_unaligned(), 13);
        assert_eq!(data.add(8).cast::<u64>().read_unaligned(), object);
        assert_eq!((pv[0], pv[25]), (0xbb, 0xbb));
        assert_eq!(observer.last_count.load(Ordering::Acquire), 0);
        assert_eq!(observer.refs.load(Ordering::Acquire), 2);
        clear_propvariant_local(data);
        assert_eq!(observer.refs.load(Ordering::Acquire), 1);

        // CopyAllItems must create a second COM reference. The releasing
        // callback sees the already-committed replacement in each store.
        assert_eq!(com_call_slot(source, 27, key, object, 0), S_OK);
        assert_eq!(com_call_slot(source, 32, copy as u64, 0, 0), S_OK);
        assert_eq!(observer.refs.load(Ordering::Acquire), 3);
        assert_eq!(com_call_slot(source, 21, key, 7, 0), S_OK);
        assert_eq!(observer.last_count.load(Ordering::Acquire), 1);
        assert_eq!(observer.refs.load(Ordering::Acquire), 2);
        observer.target.store(copy, Ordering::Release);
        assert_eq!(com_call_slot(copy, 19, key, 0, 0), S_OK);
        assert_eq!(observer.last_count.load(Ordering::Acquire), 0);
        assert_eq!(observer.refs.load(Ordering::Acquire), 1);
        assert_eq!(com_call_release(copy), 0);
        assert_eq!(com_call_release(source), 0);
    }
}
