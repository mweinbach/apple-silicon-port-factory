use super::*;
use crate::misc::mfplat::{
    MFDeserializeAttributesFromStream as load, MFSerializeAttributesToStream as save,
};
use crate::misc::ole32::{CoInitializeEx, CoUninitialize, CreateStreamOnHGlobal};

unsafe fn memory() -> ComPtr {
    let mut ptr = null_mut();
    assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut ptr), S_OK);
    ComPtr::from_raw(ptr).unwrap()
}

fn key(id: &Guid) -> u64 {
    (id as *const Guid) as u64
}

unsafe fn rewind(stream: Object) {
    assert_eq!(com_call_slot(stream, 5, 0, 0, 0), S_OK);
}

unsafe fn count(store: Object) -> u32 {
    let mut count = u32::MAX;
    assert_eq!(
        com_call_slot(store, 30, (&mut count as *mut u32) as u64, 0, 0),
        S_OK
    );
    count
}

#[test]
fn stream_replaces_values_skips_unknowns_and_reads_exactly_one_frame() {
    unsafe {
        let src = temporary_store().unwrap();
        let dst = temporary_store().unwrap();
        let other = temporary_store().unwrap();
        let stm = memory();
        let (src, dst, stm) = (src.as_ptr(), dst.as_ptr(), stm.as_ptr());
        assert_eq!(com_call_slot(src, 21, key(&MF_MT_MAJOR_TYPE), 123, 0), S_OK);
        let bytes = [9u8, 2, 7];
        assert_eq!(
            com_call_slot(src, 26, key(&MF_MT_USER_DATA), bytes.as_ptr() as u64, 3),
            S_OK
        );
        assert_eq!(
            com_call_slot(src, 27, key(&MF_MT_SUBTYPE), other.as_usize() as u64, 0),
            S_OK
        );
        assert_eq!(save(null_mut(), 0, stm), E_POINTER);
        assert_eq!(save(src, 2, stm), E_INVALIDARG);
        assert_eq!(save(src, 0, stm), S_OK);
        assert_eq!(com_call_slot(src, 20, 0, 0, 0), S_OK);
        assert_eq!(save(src, 0, stm), S_OK);
        assert_eq!(com_call_slot(dst, 21, key(&MF_MT_SUBTYPE), 456, 0), S_OK);
        rewind(stm);
        assert_eq!(load(dst, 0, stm), S_OK);
        assert_eq!(count(dst), 2);
        let mut value = 0u32;
        assert_eq!(
            com_call_slot(
                dst,
                7,
                key(&MF_MT_MAJOR_TYPE),
                (&mut value as *mut u32) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(value, 123);
        let object = &(*dst.cast::<AttrHeader>()).attrs;
        assert!(matches!(object.get_clone(&MF_MT_USER_DATA),Some(AttrValue::Blob(v)) if v==bytes));
        assert_eq!(load(dst, 0, stm), S_OK);
        assert_eq!(count(dst), 0);
        assert_eq!(load(dst, 0, stm), STG_E_READFAULT);
    }
}

#[test]
fn truncated_input_does_not_remove_destination_attributes() {
    unsafe {
        let src = temporary_store().unwrap();
        let dst = temporary_store().unwrap();
        let stm = memory();
        let (src, dst, stm) = (src.as_ptr(), dst.as_ptr(), stm.as_ptr());
        assert_eq!(com_call_slot(src, 21, key(&MF_MT_MAJOR_TYPE), 1, 0), S_OK);
        assert_eq!(save(src, 0, stm), S_OK);
        assert_eq!(com_call_slot(stm, 6, HEADER as u64 + 3, 0, 0), S_OK);
        rewind(stm);
        assert_eq!(com_call_slot(dst, 21, key(&MF_MT_SUBTYPE), 990, 0), S_OK);
        assert_eq!(load(dst, 0, stm), STG_E_READFAULT);
        let mut value = 0u32;
        assert_eq!(
            com_call_slot(
                dst,
                7,
                key(&MF_MT_SUBTYPE),
                (&mut value as *mut u32) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(value, 990);
    }
}

#[test]
fn unknown_by_reference_roundtrips_a_marshaled_interface() {
    unsafe {
        assert!(CoInitializeEx(null_mut(), 2) >= 0);
        {
            let src = temporary_store().unwrap();
            let dst = temporary_store().unwrap();
            let object = temporary_store().unwrap();
            let stm = memory();
            assert_eq!(
                com_call_slot(
                    src.as_ptr(),
                    27,
                    key(&MF_MT_SUBTYPE),
                    object.as_usize() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(save(src.as_ptr(), BYREF, stm.as_ptr()), S_OK);
            drop(src);
            rewind(stm.as_ptr());
            assert_eq!(load(dst.as_ptr(), BYREF, stm.as_ptr()), S_OK);
            let mut restored = null_mut();
            assert_eq!(
                com_call_slot(
                    dst.as_ptr(),
                    17,
                    key(&MF_MT_SUBTYPE),
                    key(&IID_IUnknown),
                    (&mut restored as *mut Object) as u64
                ),
                S_OK
            );
            assert_eq!(restored, object.as_ptr());
            com_call_release(restored);
        }
        CoUninitialize();
    }
}
