use super::*;
use crate::com::com_call_slot_raw;
use crate::misc::mfasfsrcsnk::MFCreateASFProfile;
use crate::misc::mferror::MF_E_INVALIDINDEX;
use crate::misc::mfplat::{
    format_helpers::MF_MEDIA_TYPE_AUDIO, MFCreateMediaType, MF_MT_MAJOR_TYPE,
};

const LANGUAGE: Guid = guid("72178c2b-e45b-11d5-bc2a-00b0d0f3f4ab");
const AVERAGE: Guid = guid("48f8a523-305d-422d-8524-2502dda33680");
const PEAK: Guid = guid("48f8a525-305d-422d-8524-2502dda33680");

unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj.as_ptr(), slot, args).unwrap() as HRESULT
}

unsafe fn object(obj: &ComPtr, slot: usize) -> ComPtr {
    receive_com(|out| call(obj, slot, &[out as u64])).unwrap()
}

unsafe fn number(obj: &ComPtr, slot: usize, arg: Option<u64>) -> u32 {
    let mut out = u32::MAX;
    let address = addr_of_mut!(out) as u64;
    let hr = match arg {
        Some(value) => call(obj, slot, &[value, address]),
        None => call(obj, slot, &[address]),
    };
    assert_eq!(hr, S_OK);
    out
}

unsafe fn profile() -> ComPtr {
    receive_com(|out| MFCreateASFProfile(out)).unwrap()
}

unsafe fn add(profile: &ComPtr, id: u16, average: u32, peak: u32) {
    let media = receive_com(|out| MFCreateMediaType(out)).unwrap();
    assert_eq!(
        call(
            &media,
            24,
            &[
                &MF_MT_MAJOR_TYPE as *const Guid as u64,
                &MF_MEDIA_TYPE_AUDIO as *const Guid as u64,
            ]
        ),
        S_OK
    );
    let config =
        receive_com(|out| call(profile, 38, &[media.as_ptr() as u64, out as u64])).unwrap();
    assert_eq!(call(&config, 35, &[id as u64]), S_OK);
    for (key, value) in [(&AVERAGE, average), (&PEAK, peak)] {
        if value != 0 {
            assert_eq!(
                call(&config, 21, &[key as *const Guid as u64, value as u64]),
                S_OK
            );
        }
    }
    assert_eq!(call(profile, 36, &[config.as_ptr() as u64]), S_OK);
}

unsafe fn relation(profile: &ComPtr, kind: &Guid, records: &[&[u16]]) -> ComPtr {
    let mutex = object(profile, 43);
    assert_eq!(call(&mutex, 4, &[kind as *const Guid as u64]), S_OK);
    for (i, record) in records.iter().enumerate() {
        assert_eq!(number(&mutex, 10, None) as usize, i);
        for &id in *record {
            assert_eq!(call(&mutex, 7, &[i as u64, id as u64]), S_OK);
        }
    }
    assert_eq!(call(profile, 41, &[mutex.as_ptr() as u64]), S_OK);
    mutex
}

unsafe fn make(profile: &ComPtr) -> ComPtr {
    let factory: unsafe extern "win64" fn(Object, *mut Object) -> HRESULT =
        std::mem::transmute(crate::lookup("mf.dll", "MFCreateASFStreamSelector").unwrap());
    let selector = receive_com(|out| factory(profile.as_ptr(), out)).unwrap();
    assert_eq!(
        selector.query_interface(&IID).unwrap().as_ptr(),
        selector.as_ptr()
    );
    selector
}

unsafe fn step(selector: &ComPtr, index: u32, expected: u32, values: &[(u16, u32)]) {
    let mut rate = [0xecu8; 6];
    let mut ids = vec![0xedu8; values.len() * 2 + 2];
    let mut enabled = vec![0xeeu8; values.len() * 4 + 2];
    let b = rate.as_mut_ptr().add(1).cast::<u32>();
    let n = ids.as_mut_ptr().add(1).cast::<u16>();
    let e = enabled.as_mut_ptr().add(1).cast::<u32>();
    assert_eq!(
        call(selector, 14, &[index as u64, b as u64, n as u64, e as u64]),
        S_OK
    );
    assert_eq!(b.read_unaligned(), expected);
    for (i, &pair) in values.iter().enumerate() {
        assert_eq!((n.add(i).read_unaligned(), e.add(i).read_unaligned()), pair);
    }
    assert_eq!((rate[0], rate[5]), (0xec, 0xec));
    assert_eq!((ids[0], *ids.last().unwrap()), (0xed, 0xed));
    assert_eq!((enabled[0], *enabled.last().unwrap()), (0xee, 0xee));
}

#[test]
fn profile_mutual_exclusion_copy_is_independent_and_short_array_returns_full_count() {
    unsafe {
        let profile = profile();
        let reserved = 1usize as Object;
        let mut sentinel = reserved;
        assert_eq!(
            call(&profile, 47, &[addr_of_mut!(sentinel) as u64]),
            E_NOTIMPL
        );
        assert_eq!(sentinel, reserved);
        let object_before = object(&profile, 43);
        assert_eq!(number(&profile, 39, None), 0);
        drop(object_before);
        let mutex = relation(&profile, &LANGUAGE, &[&[1, 2], &[3, 4]]);
        assert_eq!(call(&mutex, 7, &[1, 3]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&mutex, 8, &[0, 7]), MF_E_INVALIDREQUEST);
        assert_eq!(call(&mutex, 7, &[0, 128]), MF_E_INVALIDSTREAMNUMBER);
        let mut n = 0u32;
        let count = addr_of_mut!(n) as u64;
        assert_eq!(call(&mutex, 6, &[1, 0, count]), S_OK);
        assert_eq!(n, 2);
        n = 1;
        let mut bytes = [0xbcu8; 4];
        assert_eq!(
            call(&mutex, 6, &[1, bytes.as_mut_ptr().add(1) as u64, count]),
            S_OK
        );
        assert_eq!(n, 2);
        assert_eq!(bytes, [0xbc, 3, 0, 0xbc]);
        let copy = object(&profile, 48);
        let cloned = receive_com(|out| call(&copy, 40, &[0, out as u64])).unwrap();
        assert_ne!(cloned.as_ptr(), mutex.as_ptr());
        assert_eq!(call(&mutex, 9, &[0]), S_OK);
        assert_eq!(call(&mutex, 9, &[1]), MF_E_INVALIDINDEX);
        assert_eq!(number(&mutex, 5, None), 1);
        assert_eq!(number(&cloned, 5, None), 2);
        assert_eq!(call(&cloned, 8, &[0, 2]), S_OK);
        assert_eq!(call(&cloned, 6, &[0, 0, count]), S_OK);
        assert_eq!(n, 1);
        assert_eq!(call(&profile, 42, &[0]), S_OK);
        assert_eq!(number(&profile, 39, None), 0);
        assert_eq!(number(&copy, 39, None), 1);
    }
}

#[test]
fn bitrate_steps_respect_manual_outputs_flags_and_unaligned_fifth_argument() {
    unsafe {
        let p = profile();
        add(&p, 9, 96_000, 128_000);
        add(&p, 127, 192_000, 240_000);
        add(&p, 2, 24_000, 32_000);
        let mutex = relation(&p, &BITRATE, &[&[9], &[127]]);
        let selector = make(&p);
        let s = &selector;
        assert_eq!(number(s, 3, None), 3);
        assert_eq!(number(s, 4, None), 2);
        assert_eq!(number(s, 5, Some(0)), 2);
        let mut numbers = [0u16; 2];
        assert_eq!(call(s, 6, &[0, numbers.as_mut_ptr() as u64]), S_OK);
        assert_eq!(numbers, [9, 127]);
        assert_eq!(number(s, 7, Some(127)), 0);
        assert_eq!(number(s, 7, Some(2)), 1);
        assert_eq!(number(s, 10, Some(0)), 1);
        let retained = receive_com(|out| call(s, 11, &[0, 0, out as u64])).unwrap();
        assert_eq!(retained.as_ptr(), mutex.as_ptr());
        assert_eq!(number(s, 13, None), 2);
        step(s, 0, 160_000, &[(9, ALL), (127, OFF), (2, ALL)]);
        step(s, 1, 272_000, &[(9, OFF), (127, ALL), (2, ALL)]);
        assert_eq!(number(s, 15, Some(271_999)), 0);
        assert_eq!(number(s, 15, Some(272_000)), 1);
        assert_eq!(call(s, 16, &[4]), E_INVALIDARG);
        assert_eq!(
            call(s, 16, &[(USE_AVERAGE | DISABLE_THINNING) as u64]),
            S_OK
        );
        assert_eq!(call(s, 9, &[1, CLEAN as u64]), MF_E_INVALIDREQUEST);
        step(s, 0, 120_000, &[(9, ALL), (127, OFF), (2, ALL)]);
        assert_eq!(call(s, 16, &[USE_AVERAGE as u64]), S_OK);
        assert_eq!(call(s, 9, &[1, CLEAN as u64]), S_OK);
        assert_eq!(number(s, 8, Some(1)), CLEAN);
        step(s, 1, 216_000, &[(9, OFF), (127, ALL), (2, CLEAN)]);
        assert_eq!(call(s, 12, &[0, 0, 2]), MF_E_INVALIDREQUEST);
        assert_eq!(call(s, 12, &[0, 0, 1]), S_OK);
        assert_eq!(call(s, 9, &[1, OFF as u64]), S_OK);
        assert_eq!(number(s, 13, None), 1);
        step(s, 0, 192_000, &[(9, OFF), (127, ALL), (2, OFF)]);
        assert_eq!(
            call(s, 6, &[3, numbers.as_mut_ptr() as u64]),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(call(s, 14, &[0, 0, 0, 0]), E_POINTER);
    }
}

#[test]
fn overlapping_automatic_constraints_require_a_manual_record() {
    unsafe {
        let p = profile();
        for id in 1..=3 {
            add(&p, id, u32::from(id) * 100, 0);
        }
        relation(&p, &BITRATE, &[&[1], &[2]]);
        relation(&p, &BITRATE, &[&[2], &[3]]);
        let s = make(&p);
        let mut count = 0xfeedu32;
        assert_eq!(
            call(&s, 13, &[addr_of_mut!(count) as u64]),
            MF_E_UNSUPPORTED_REPRESENTATION
        );
        assert_eq!(count, 0xfeed);
        assert_eq!(call(&s, 12, &[0, 0, 0]), S_OK);
        assert_eq!(number(&s, 13, None), 1);
        step(&s, 0, 400, &[(1, ALL), (2, OFF), (3, ALL)]);
    }
}

#[test]
fn language_records_constrain_bandwidth_and_missing_rates_are_not_fabricated() {
    unsafe {
        let p = profile();
        let mut out = null_mut::<c_void>();
        assert_eq!(MFCreateASFStreamSelector(null_mut(), &mut out), E_POINTER);
        assert_eq!(
            MFCreateASFStreamSelector(p.as_ptr(), &mut out),
            E_INVALIDARG
        );
        for (id, rate) in [(1, 10), (2, 20), (3, 30), (4, 40)] {
            add(&p, id, rate, 0);
        }
        relation(&p, &BITRATE, &[&[1], &[2]]);
        relation(&p, &BITRATE, &[&[3], &[4]]);
        relation(&p, &LANGUAGE, &[&[1, 2], &[3, 4]]);
        let selector = make(&p);
        assert_eq!(number(&selector, 4, None), 1);
        assert_eq!(number(&selector, 10, Some(0)), 3);
        assert_eq!(number(&selector, 13, None), 2);
        step(&selector, 1, 20, &[(1, OFF), (2, ALL), (3, OFF), (4, OFF)]);
        assert_eq!(call(&selector, 12, &[0, 2, 1]), S_OK);
        step(&selector, 0, 30, &[(1, OFF), (2, OFF), (3, ALL), (4, OFF)]);
        let missing = profile();
        add(&missing, 7, 0, 0);
        let mut n = 0xfeedu32;
        assert_eq!(
            call(&make(&missing), 13, &[addr_of_mut!(n) as u64]),
            MF_E_ATTRIBUTENOTFOUND
        );
        assert_eq!(n, 0xfeed);
        relation(&missing, &BITRATE, &[&[1]]);
        assert_eq!(
            MFCreateASFStreamSelector(missing.as_ptr(), &mut out),
            MF_E_INVALIDSTREAMNUMBER
        );
        assert!(out.is_null());
    }
}
