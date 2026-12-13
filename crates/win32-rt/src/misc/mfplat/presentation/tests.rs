use super::*;
use crate::com::{guid, Guid};
use crate::misc::mfplat::{
    format_helpers::MF_MEDIA_TYPE_AUDIO, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA,
};
use crate::misc::ole32::CoTaskMemFree;
use std::ptr::null_mut;

const KEY: Guid = guid("cadb2868-3756-4771-b5bf-b0c4e2b27e58");
const PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");

fn key(g: &Guid) -> u64 {
    g as *const _ as u64
}

unsafe fn media(value: u32, user_data: &[u8]) -> ComPtr {
    let mt = receive_com(|out| MFCreateMediaType(out)).unwrap();
    for (k, v) in [
        (MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_AUDIO),
        (MF_MT_SUBTYPE, PCM),
    ] {
        assert_eq!(com_call_slot(mt.as_ptr(), 24, key(&k), key(&v), 0), S_OK);
    }
    assert_eq!(
        com_call_slot(mt.as_ptr(), 21, key(&KEY), value.into(), 0),
        S_OK
    );
    assert_eq!(
        com_call_slot(
            mt.as_ptr(),
            26,
            key(&MF_MT_USER_DATA),
            user_data.as_ptr() as _,
            user_data.len() as _
        ),
        S_OK
    );
    mt
}

unsafe fn new_pd() -> ComPtr {
    let types = [media(11, &[1]), media(22, &[])];
    let raw = types.each_ref().map(ComPtr::as_ptr);
    let mut streams = Vec::new();
    for (i, id) in [17, 29, 61].into_iter().enumerate() {
        let sd = receive_com(|p| MFCreateStreamDescriptor(id, 2, raw.as_ptr(), p)).unwrap();
        assert_eq!(
            com_call_slot(sd.as_ptr(), 21, key(&KEY), id as u64 * 2, 0),
            S_OK
        );
        let h = handler(&sd).unwrap();
        if i == 0 {
            assert_eq!(com_call_slot(h.as_ptr(), 6, raw[1] as _, 0, 0), S_OK);
        } else if i == 2 {
            let alt = media(11, &[8, 7, 4]);
            assert_eq!(
                com_call_slot(h.as_ptr(), 6, alt.as_usize() as _, 0, 0),
                S_OK
            );
        }
        streams.push(sd);
    }
    let raw: Vec<_> = streams.iter().map(ComPtr::as_ptr).collect();
    let pd = receive_com(|p| MFCreatePresentationDescriptor(3, raw.as_ptr(), p)).unwrap();
    assert_eq!(com_call_slot(pd.as_ptr(), 35, 0, 0, 0), S_OK);
    assert_eq!(com_call_slot(pd.as_ptr(), 35, 2, 0, 0), S_OK);
    assert_eq!(com_call_slot(pd.as_ptr(), 21, key(&KEY), 777, 0), S_OK);
    assert_eq!(
        com_call_slot(pd.as_ptr(), 27, key(&MF_MT_USER_DATA), raw[0] as _, 0),
        S_OK
    );
    pd
}

unsafe fn get_value(obj: &ComPtr) -> u32 {
    let mut value = 0u32;
    assert_eq!(
        com_call_slot(obj.as_ptr(), 7, key(&KEY), &mut value as *mut _ as _, 0),
        S_OK
    );
    value
}

#[test]
fn descriptor_round_trip_preserves_selection_and_distinct_types() {
    unsafe {
        let pd = new_pd();
        let mut sentinels = [0xa5u8; 15];
        let size = sentinels.as_mut_ptr().add(1).cast::<u32>();
        let data = sentinels.as_mut_ptr().add(5).cast::<*mut u8>();
        assert_eq!(
            MFSerializePresentationDescriptor(pd.as_ptr(), size, data),
            S_OK
        );
        drop(pd);
        let (size, data) = (size.read_unaligned(), data.read_unaligned());
        assert_eq!((sentinels[0], sentinels[13]), (0xa5, 0xa5));
        let mut bytes = vec![0xcc];
        bytes.extend_from_slice(std::slice::from_raw_parts(data, size as usize));
        CoTaskMemFree(data.cast());
        let copy =
            receive_com(|p| MFDeserializePresentationDescriptor(size, bytes.as_ptr().add(1), p))
                .unwrap();
        drop(bytes);
        assert_eq!(get_value(&copy), 777);
        assert_eq!(get_dword(copy.as_ptr(), 30), Ok(1)); // IUnknown omitted
        assert_eq!(get_dword(copy.as_ptr(), 33), Ok(3));
        for (i, id) in [17, 29, 61].into_iter().enumerate() {
            let (selected, sd) = stream_at(copy.as_ptr(), i as _).unwrap();
            assert_eq!(selected, i != 1);
            assert_eq!(get_dword(sd.as_ptr(), 33), Ok(id));
            assert_eq!(get_value(&sd), 2 * id);
            let h = handler(&sd).unwrap();
            assert_eq!(get_dword(h.as_ptr(), 4), Ok(2));
            let first = type_at(&h, 0).unwrap();
            let second = type_at(&h, 1).unwrap();
            assert_eq!((get_value(&first), get_value(&second)), (11, 22));
            let current = current_type(&h).unwrap();
            match i {
                0 => assert_eq!(current.unwrap().as_ptr(), second.as_ptr()),
                1 => assert!(current.is_none()),
                _ => {
                    let active = current.unwrap();
                    assert_ne!(active.as_ptr(), first.as_ptr());
                    assert_eq!(get_value(&active), 11);
                    let mut len = 0u32;
                    assert_eq!(
                        com_call_slot(
                            active.as_ptr(),
                            14,
                            key(&MF_MT_USER_DATA),
                            &mut len as *mut _ as _,
                            0
                        ),
                        S_OK
                    );
                    assert_eq!(len, 3);
                }
            }
        }
    }
}

#[test]
fn malformed_and_truncated_descriptor_data_never_publishes_a_partial_object() {
    unsafe {
        let pd = new_pd();
        let bytes = Writer::default().encode(pd.as_ptr()).unwrap();
        let sentinel = 0x3b43usize as Object;
        let mut out = sentinel;
        for len in [0, 1, 19, 20, 44, 88, bytes.len() - 1] {
            assert!(MFDeserializePresentationDescriptor(len as _, bytes.as_ptr(), &mut out) < 0);
            assert_eq!(out, sentinel);
        }
        let attr_size = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        for field in [0, 4, 8, 12, 16 + attr_size, 20 + attr_size, 24 + attr_size] {
            let mut broken = bytes.clone();
            broken[field..field + 4].fill(0xff);
            assert!(
                MFDeserializePresentationDescriptor(broken.len() as _, broken.as_ptr(), &mut out)
                    < 0
            );
            assert_eq!(out, sentinel);
        }
        let mut extended = bytes;
        extended.push(1);
        assert_eq!(
            MFDeserializePresentationDescriptor(extended.len() as _, extended.as_ptr(), &mut out),
            E_INVALIDARG
        );
        assert_eq!(out, sentinel);
        assert_eq!(
            MFDeserializePresentationDescriptor(42, std::ptr::null(), &mut out),
            E_POINTER
        );
        let mut size = 55;
        assert_eq!(
            MFSerializePresentationDescriptor(pd.as_ptr(), &mut size, null_mut()),
            E_POINTER
        );
        assert_eq!(size, 55);
    }
}

#[test]
fn empty_presentation_still_round_trips() {
    unsafe {
        let pd = receive_com(|p| MFCreatePresentationDescriptor(0, std::ptr::null(), p)).unwrap();
        let bytes = Writer::default().encode(pd.as_ptr()).unwrap();
        let copy = Reader(&bytes).decode().unwrap();
        assert_eq!(get_dword(copy.as_ptr(), 33), Ok(0));
    }
}
