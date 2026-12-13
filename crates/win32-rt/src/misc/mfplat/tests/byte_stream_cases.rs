//! Coverage for file and IStream byte streams. Based on the contracts tested
//! by Wine 12.0-rc2 dlls/mfplat/tests/mfplat.c (Copyright 2015 Michael Müller,
//! LGPL-2.1-or-later), plus lifecycle, async and WinRT cases.

use super::*;
use crate::com::{com_call_slot, ComPtr};
use crate::misc::mfreadwrite::IID_IMFByteStream;
use crate::misc::ole32::CreateStreamOnHGlobal;
use crate::misc::shcore::CreateRandomAccessStreamOverStream;
use crate::misc::windows_storage::IID_IRandomAccessStream;
use crate::strings::{from_wide, to_wide_z};
use crate::types::{E_NOINTERFACE, E_POINTER};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

type Object = *mut c_void;
type MakeStream = unsafe extern "win64" fn(Object, *mut Object) -> HRESULT;
type Get32 = unsafe extern "win64" fn(Object, *mut u32) -> HRESULT;
type Get64 = unsafe extern "win64" fn(Object, *mut u64) -> HRESULT;
type Set64 = unsafe extern "win64" fn(Object, u64) -> HRESULT;
type NoArgs = unsafe extern "win64" fn(Object) -> HRESULT;
type Read = unsafe extern "win64" fn(Object, *mut u8, u32, *mut u32) -> HRESULT;
type Write = unsafe extern "win64" fn(Object, *const u8, u32, *mut u32) -> HRESULT;
type Seek = unsafe extern "win64" fn(Object, u32, i64, u32, *mut u64) -> HRESULT;
type End = unsafe extern "win64" fn(Object, Object, *mut u32) -> HRESULT;

const SHARING_VIOLATION: HRESULT = 0x8007_0020u32 as HRESULT;
const ACCESS_DENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;
const MF_E_UNEXPECTED: HRESULT = 0xc00d_36bbu32 as HRESULT;

unsafe fn make_memory_stream() -> ComPtr {
    let mut stream = null_mut();
    assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stream), S_OK);
    ComPtr::from_raw(stream).unwrap()
}

unsafe fn make_adapter(stream: Object) -> ComPtr {
    let create: MakeStream =
        std::mem::transmute(crate::lookup("mfplat.dll", "MFCreateMFByteStreamOnStream").unwrap());
    let mut out = [0xa5u8; 10];
    let address = out.as_mut_ptr().add(1).cast::<Object>();
    assert_eq!(create(stream, address), S_OK);
    assert_eq!((out[0], out[9]), (0xa5, 0xa5));
    ComPtr::from_raw(address.read_unaligned()).unwrap()
}

unsafe fn value64(obj: Object, slot: usize) -> u64 {
    let mut bytes = [0x9au8; 10];
    let p = bytes.as_mut_ptr().add(1).cast();
    assert_eq!(vslot::<Get64>(obj, slot)(obj, p), S_OK);
    assert_eq!((bytes[0], bytes[9]), (0x9a, 0x9a));
    p.read_unaligned()
}

unsafe fn stream_identity(obj: &ComPtr) {
    let attrs = obj.query_interface(&IID_IMFAttributes).unwrap();
    assert_ne!(attrs.as_ptr(), obj.as_ptr());
    for id in [IID_IMFByteStream, IID_IUnknown] {
        let identity = attrs.query_interface(&id).unwrap();
        assert_eq!(identity.as_ptr(), obj.as_ptr());
    }
}

#[test]
fn istream_has_its_own_cursor_identity_and_eof() {
    unsafe {
        let stream = make_memory_stream();
        let obj = make_adapter(stream.as_ptr());
        stream_identity(&obj);
        let ptr = obj.as_ptr();
        let mut out = null_mut();
        assert_eq!(
            MFCreateMFByteStreamOnStream(null_mut(), &mut out),
            E_POINTER
        );
        assert_eq!(
            MFCreateMFByteStreamOnStream(stream.as_ptr(), null_mut()),
            E_POINTER
        );
        assert_eq!(
            com_call_qi(ptr, &IID_IMFGetService, &mut out),
            E_NOINTERFACE
        );
        assert_eq!(vslot::<Get64>(ptr, 4)(ptr, null_mut()), E_INVALIDARG);

        let mut flags = 0;
        assert_eq!(vslot::<Get32>(ptr, 3)(ptr, &mut flags), S_OK);
        assert_eq!(flags, 7); // This runtime's IStream::Stat reports STGM_READWRITE.
        let mut size = 0;
        let payload = [0x21u8, 0, 0x22, 0x23];
        assert_eq!(
            vslot::<Write>(ptr, 12)(ptr, payload.as_ptr(), 4, &mut size),
            S_OK
        );
        assert_eq!(size, 4);
        assert_eq!(value64(ptr, 4), 4);
        assert_eq!(value64(ptr, 6), 4);
        let seek: Seek = vslot(ptr, 15);
        let mut pos = 0xbeef;
        assert_eq!(seek(ptr, 1, -5, 0, &mut pos), E_INVALIDARG);
        assert_eq!(seek(ptr, 1, 0, 2, &mut pos), E_INVALIDARG);
        assert_eq!(seek(ptr, 2, 0, 0, &mut pos), E_INVALIDARG);
        assert_eq!(pos, 0xbeef);
        assert_eq!(seek(ptr, 1, -3, 1, &mut pos), S_OK);
        assert_eq!(pos, 1);
        // IStream's physical position remains at 4 until the adapter transfers data.
        let mut raw = 0u64;
        assert_eq!(
            com_call_slot(stream.as_ptr(), 5, 0, 1, addr_of_mut!(raw) as u64),
            S_OK
        );
        assert_eq!(raw, 4);

        let mut buf = [0x7bu8; 6];
        let read: Read = vslot(ptr, 9);
        assert_eq!(read(ptr, buf.as_mut_ptr().add(1), 4, &mut size), S_OK);
        assert_eq!(size, 3);
        assert_eq!(buf, [0x7b, 0, 0x22, 0x23, 0x7b, 0x7b]);
        assert_eq!(read(ptr, buf.as_mut_ptr(), 1, &mut size), S_OK);
        assert_eq!(size, 0);
        let mut end = FALSE;
        type IsEnd = unsafe extern "win64" fn(Object, *mut BOOL) -> HRESULT;
        assert_eq!(vslot::<IsEnd>(ptr, 8)(ptr, &mut end), S_OK);
        assert_eq!(end, TRUE);
        assert_eq!(vslot::<Set64>(ptr, 5)(ptr, 2), S_OK);
        assert_eq!(value64(ptr, 4), 2);
        assert_eq!(value64(ptr, 6), 4);
        for _ in 0..2 {
            assert_eq!(vslot::<NoArgs>(ptr, 17)(ptr), S_OK);
        }
        assert_eq!(vslot::<Set64>(ptr, 7)(ptr, 0), S_OK);
        assert_eq!(read(ptr, buf.as_mut_ptr(), 6, &mut size), S_OK);
        assert_eq!((&buf[..2], size), (&payload[..2], 2));
        drop(obj);
        assert_eq!(com_call_release(stream.into_raw()), 0);
    }
}

#[test]
fn winrt_stream_ex_requires_random_access_and_roundtrips() {
    unsafe {
        let create: MakeStream = std::mem::transmute(
            crate::lookup("mfplat.dll", "MFCreateMFByteStreamOnStreamEx").unwrap(),
        );
        let original = make_memory_stream();
        let mut out = original.as_ptr();
        assert_eq!(create(original.as_ptr(), &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        let mut random = null_mut();
        assert_eq!(
            CreateRandomAccessStreamOverStream(
                original.as_ptr(),
                0,
                &IID_IRandomAccessStream,
                &mut random
            ),
            S_OK
        );
        assert_eq!(create(random, &mut out), S_OK);
        com_call_release(random);
        let obj = ComPtr::from_raw(out).unwrap();
        stream_identity(&obj);
        let mut size = 0;
        assert_eq!(
            vslot::<Write>(out, 12)(out, b"WinRT".as_ptr(), 5, &mut size),
            S_OK
        );
        assert_eq!(size, 5);
        assert_eq!(value64(out, 4), 5);
        assert_eq!(vslot::<Set64>(out, 7)(out, 0), S_OK);
        let mut data = [0; 5];
        assert_eq!(
            vslot::<Read>(out, 9)(out, data.as_mut_ptr(), 5, &mut size),
            S_OK
        );
        assert_eq!((data, size), (*b"WinRT", 5));
    }
}

#[test]
fn wrapper_preserves_source_and_forwards_attribute_and_stack_arguments() {
    unsafe {
        let original = make_memory_stream();
        let adapter = make_adapter(original.as_ptr());
        let source = adapter.as_ptr();
        let create: MakeStream = std::mem::transmute(
            crate::lookup("mfplat.dll", "MFCreateMFByteStreamWrapper").unwrap(),
        );
        let mut wrapper = null_mut();
        assert_eq!(create(source, &mut wrapper), S_OK);
        assert_ne!(source, wrapper);
        let wrapped = ComPtr::from_raw(wrapper).unwrap();
        stream_identity(&wrapped);
        let attrs = wrapped.query_interface(&IID_IMFAttributes).unwrap();
        let key = guid("d96b0197-2a11-4f41-9639-4ee4cb215bb4");
        let source_attrs = adapter.query_interface(&IID_IMFAttributes).unwrap();
        assert_eq!(
            com_call_slot(attrs.as_ptr(), 21, &key as *const Guid as u64, 0x7254, 0),
            S_OK
        );
        let mut value = 0u32;
        assert_eq!(
            com_call_slot(
                source_attrs.as_ptr(),
                7,
                &key as *const Guid as u64,
                addr_of_mut!(value) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(value, 0x7254);

        let mut pos = 0;
        assert_eq!(
            vslot::<Seek>(wrapper, 15)(wrapper, 0, 0x1_0000_0002, 0, &mut pos),
            S_OK
        );
        assert_eq!(pos, 0x1_0000_0002);
        assert_eq!(value64(source, 6), pos);
        assert_eq!(vslot::<NoArgs>(wrapper, 17)(wrapper), S_OK);
        assert_eq!(
            vslot::<Get64>(wrapper, 6)(wrapper, &mut pos),
            MF_E_INVALIDREQUEST
        );
        assert_eq!(value64(source, 6), 0x1_0000_0002);
        let mut count = 0;
        assert_eq!(
            vslot::<Get32>(attrs.as_ptr(), 30)(attrs.as_ptr(), &mut count),
            S_OK
        );
        assert_eq!(count, 1);
    }
}

struct Directory(std::path::PathBuf);

impl Directory {
    fn new() -> Self {
        let host =
            std::env::temp_dir().join(format!("mf-stream-{}-{}", std::process::id(), unsafe {
                libc::arc4random()
            }));
        std::fs::create_dir(&host).unwrap();
        Self(host)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn file_modes_metadata_sharing_and_close_use_the_guest_mount() {
    unsafe {
        let dir = Directory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\MFStreams", &dir.0);
        let file = dir.0.join("bytes.dat");
        let guest = r"Q:\MFStreams\bytes.dat";
        let name = to_wide_z(guest);
        let mut out = null_mut();
        type CreateFile =
            unsafe extern "win64" fn(u32, u32, u32, *const u16, *mut Object) -> HRESULT;
        let create: CreateFile =
            std::mem::transmute(crate::lookup("mfplat.dll", "MFCreateFile").unwrap());
        assert_eq!(create(1, 0, 0, null(), &mut out), E_POINTER);
        assert_eq!(create(1, 0, 0, name.as_ptr(), &mut out), FILE_NOT_FOUND);
        for (access, mode, flags) in [(0, 1, 0), (1, 5, 0), (1, 0, 4)] {
            assert_eq!(
                create(access, mode, flags, name.as_ptr(), &mut out),
                E_INVALIDARG
            );
        }
        assert!(!file.exists());
        std::fs::write(&file, b"abcdef").unwrap();
        assert_eq!(create(1, 0, 0, name.as_ptr(), &mut out), S_OK);
        let stream = ComPtr::from_raw(out).unwrap();
        stream_identity(&stream);
        let ptr = stream.as_ptr();
        let service = stream.query_interface(&IID_IMFGetService).unwrap();
        let mut unknown: Object = null_mut();
        assert_eq!(
            com_call_slot(
                service.as_ptr(),
                3,
                &IID_IUnknown as *const Guid as u64,
                &IID_IUnknown as *const Guid as u64,
                addr_of_mut!(unknown) as u64
            ),
            MF_E_UNSUPPORTED_SERVICE
        );
        assert!(unknown.is_null());
        let mut flags = 0;
        assert_eq!(vslot::<Get32>(ptr, 3)(ptr, &mut flags), S_OK);
        assert_eq!(flags, 0x805);
        let attrs = stream.query_interface(&IID_IMFAttributes).unwrap();
        let mut count = 0;
        assert_eq!(
            vslot::<Get32>(attrs.as_ptr(), 30)(attrs.as_ptr(), &mut count),
            S_OK
        );
        assert_eq!(count, 2);
        let mut origin: *mut u16 = null_mut();
        let key = guid("fc358288-3cb6-460c-a424-b6681260375a");
        assert_eq!(
            com_call_slot(
                attrs.as_ptr(),
                13,
                &key as *const Guid as u64,
                addr_of_mut!(origin) as u64,
                addr_of_mut!(count) as u64
            ),
            S_OK
        );
        assert_eq!(from_wide(origin), guest);
        CoTaskMemFree(origin.cast());
        let time_key = guid("fc35828b-3cb6-460c-a424-b6681260375a");
        assert_eq!(
            com_call_slot(
                attrs.as_ptr(),
                14,
                &time_key as *const Guid as u64,
                addr_of_mut!(count) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(count, 8);

        assert_eq!(create(3, 4, 0, name.as_ptr(), &mut out), SHARING_VIOLATION);
        assert!(out.is_null());
        assert_eq!(std::fs::read(&file).unwrap(), b"abcdef");
        assert_eq!(vslot::<Set64>(ptr, 5)(ptr, 3), ACCESS_DENIED);
        let mut data = [0; 7];
        assert_eq!(
            vslot::<Read>(ptr, 9)(ptr, data.as_mut_ptr(), 7, &mut count),
            S_OK
        );
        assert_eq!(count, 6);
        assert_eq!(data, *b"abcdef\0");
        assert_eq!(vslot::<NoArgs>(ptr, 17)(ptr), S_OK);
        assert_eq!(vslot::<NoArgs>(ptr, 17)(ptr), S_OK);
        assert_eq!(vslot::<Get32>(ptr, 3)(ptr, &mut flags), MF_E_INVALIDREQUEST);
        assert_eq!(create(3, 2, 0, name.as_ptr(), &mut out), S_OK);
        assert_eq!(value64(out, 4), 0);
        assert_eq!(
            vslot::<Write>(out, 12)(out, b"1234".as_ptr(), 4, &mut count),
            S_OK
        );
        assert_eq!(count, 4);
        assert_eq!(vslot::<Set64>(out, 5)(out, 3), S_OK);
        assert_eq!(value64(out, 6), 4);
        assert_eq!(vslot::<NoArgs>(out, 16)(out), S_OK);
        assert_eq!(com_call_release(out), 0);
        assert_eq!(std::fs::read(file).unwrap(), b"123");
    }
}

#[test]
fn file_sharing_covers_hard_links_and_kernel_handles_before_truncation() {
    use crate::kernel32::{file::CreateFileW, threads::CloseHandle};
    use crate::types::INVALID_HANDLE_VALUE;
    unsafe {
        let dir = Directory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\MFShare", &dir.0);
        let file = dir.0.join("one.dat");
        std::fs::write(&file, b"retained").unwrap();
        std::fs::hard_link(&file, dir.0.join("alias.dat")).unwrap();
        let path = to_wide_z(r"Q:\MFShare\one.dat");
        let alias = to_wide_z(r"Q:\MFShare\alias.dat");
        let mut raw = vec![0xbbu8; path.len() * 2 + 2];
        let odd = raw.as_mut_ptr().add(1);
        std::ptr::copy_nonoverlapping(path.as_ptr().cast::<u8>(), odd, path.len() * 2);
        let mut out = 1usize as Object;
        let bad = 1usize as *const u16;
        assert_eq!(
            MFCreateFile(1, 0, 0, bad, &mut out),
            0x8007_03e6u32 as HRESULT
        );
        assert!(out.is_null());
        assert_eq!(MFCreateFile(1, 0, 0, odd.cast(), &mut out), S_OK);
        let reader = ComPtr::from_raw(out).unwrap();
        assert_eq!(
            MFCreateFile(2, 2, 0, alias.as_ptr(), &mut out),
            SHARING_VIOLATION
        );
        let denied = CreateFileW(alias.as_ptr(), 0x4000_0000, 7, null_mut(), 2, 0, null_mut());
        assert_eq!(denied, INVALID_HANDLE_VALUE);
        assert_eq!(crate::teb::last_error(), 32);
        assert_eq!(std::fs::read(&file).unwrap(), b"retained");
        drop(reader);
        let writer = CreateFileW(alias.as_ptr(), 0x4000_0000, 7, null_mut(), 3, 0, null_mut());
        assert_ne!(writer, INVALID_HANDLE_VALUE);
        assert_eq!(
            MFCreateFile(1, 0, 0, path.as_ptr(), &mut out),
            SHARING_VIOLATION
        );
        assert_eq!(MFCreateFile(1, 0, 2, path.as_ptr(), &mut out), S_OK);
        assert_eq!(com_call_release(out), 0);
        assert_ne!(CloseHandle(writer), 0);
        assert_eq!(MFCreateFile(3, 2, 0, path.as_ptr(), &mut out), S_OK);
        assert_eq!(com_call_release(out), 0);
        assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
    }
}

#[test]
fn temp_file_lives_until_close() {
    unsafe {
        let dir = Directory::new();
        let guest = crate::process::get_env("TMP")
            .or_else(|| crate::process::get_env("TEMP"))
            .unwrap_or_else(|| r"C:\Windows\Temp".into());
        let _mount =
            crate::path::tests::scoped_mount_for_test(&crate::path::absolute(&guest), &dir.0);
        let mut ptr = null_mut();
        assert_eq!(MFCreateTempFile(3, 0, 0, &mut ptr), FILE_NOT_FOUND);
        assert_eq!(MFCreateTempFile(3, 1, 0, &mut ptr), S_OK);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        let mut count = 0;
        assert_eq!(
            vslot::<Write>(ptr, 12)(ptr, b"test".as_ptr(), 4, &mut count),
            S_OK
        );
        assert_eq!(value64(ptr, 4), 4);
        assert_eq!(vslot::<NoArgs>(ptr, 17)(ptr), S_OK);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        assert_eq!(com_call_release(ptr), 0);
    }
}

fn await_result(calls: &(Mutex<Vec<(usize, usize)>>, Condvar), expected: Object) -> ComPtr {
    let (lock, cv) = calls;
    let mut results = cv
        .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |items| {
            items.is_empty()
        })
        .unwrap()
        .0;
    assert_eq!(results.len(), 1);
    let (raw, state) = results.remove(0);
    assert_eq!(state, expected as usize);
    unsafe { ComPtr::from_raw(raw as Object).unwrap() }
}

#[test]
fn asf_index_views_use_relative_io_and_preserve_the_parent_cursor() {
    let _platform = StartedPlatform::new();
    unsafe {
        type MakeIndex = unsafe extern "win64" fn(Object, u64, *mut Object) -> HRESULT;
        type BeginRead = unsafe extern "win64" fn(Object, *mut u8, u32, Object, Object) -> HRESULT;
        let make: MakeIndex =
            std::mem::transmute(crate::lookup("mf.dll", "MFCreateASFIndexerByteStream").unwrap());
        for wrapped in [false, true] {
            let mem = make_memory_stream();
            let source = make_adapter(mem.as_ptr());
            // The wrapper forces dispatch through the foreign COM path.
            let parent = if wrapped {
                let mut raw = null_mut();
                assert_eq!(MFCreateMFByteStreamWrapper(source.as_ptr(), &mut raw), S_OK);
                ComPtr::from_raw(raw).unwrap()
            } else {
                source.clone()
            };
            let p = parent.as_ptr();
            let mut n = 0u32;
            assert_eq!(
                vslot::<Write>(p, 12)(p, b"headindex".as_ptr(), 9, &mut n),
                S_OK
            );
            assert_eq!(n, 9);
            assert_eq!(vslot::<Set64>(p, 7)(p, 2), S_OK);
            let mut raw = 1usize as Object;
            assert_eq!(make(p, 4, null_mut()), E_POINTER);
            assert_eq!(make(null_mut(), 4, &mut raw), E_POINTER);
            assert!(raw.is_null());
            assert_eq!(make(p, 10, &mut raw), MF_E_UNEXPECTED);
            assert_eq!(make(p, u64::MAX, &mut raw), MF_E_UNEXPECTED);
            assert_eq!(make(p, 4, &mut raw), S_OK);
            let index = ComPtr::from_raw(raw).unwrap();
            let q = index.as_ptr();
            assert_eq!((value64(q, 4), value64(q, 6)), (5, 0));
            assert_eq!(vslot::<Set64>(q, 7)(q, i64::MAX as u64), E_INVALIDARG);
            assert_eq!(vslot::<Set64>(q, 5)(q, u64::MAX), E_INVALIDARG);
            assert_eq!(value64(q, 6), 0);
            let (cb, calls) = make_test_callback(0);
            let _callback = ComPtr::from_raw(cb).unwrap();
            let bytes = Box::into_raw(Box::new([0xcdu8; 8]));
            assert_eq!(
                vslot::<BeginRead>(q, 10)(q, bytes.cast::<u8>().add(1), 6, cb, p),
                S_OK
            );
            let result = await_result(&calls, p);
            let bytes = Box::from_raw(bytes);
            assert_eq!(vslot::<End>(q, 11)(q, result.as_ptr(), &mut n), S_OK);
            assert_eq!(n, 5);
            assert_eq!(&*bytes, b"\xcdindex\xcd\xcd");
            assert_eq!((value64(p, 6), value64(q, 6)), (2, 5));
            assert_eq!(vslot::<Set64>(q, 5)(q, 2), S_OK);
            assert_eq!((value64(p, 4), value64(q, 4)), (6, 2));
            assert_eq!(make(p, 6, &mut raw), S_OK);
            let append = ComPtr::from_raw(raw).unwrap();
            let a = append.as_ptr();
            assert_eq!(vslot::<Write>(a, 12)(a, b"FO".as_ptr(), 2, &mut n), S_OK);
            assert_eq!(vslot::<NoArgs>(a, 16)(a), S_OK);
            assert_eq!(vslot::<NoArgs>(q, 17)(q), S_OK);
            assert_eq!(vslot::<Set64>(q, 7)(q, 0), MF_E_INVALIDREQUEST);
            assert_eq!((value64(p, 4), value64(p, 6)), (8, 2));
            assert_eq!(vslot::<Set64>(p, 7)(p, 0), S_OK);
            let mut bytes = [0u8; 8];
            assert_eq!(vslot::<Read>(p, 9)(p, bytes.as_mut_ptr(), 8, &mut n), S_OK);
            assert_eq!(&bytes, b"headinFO");
        }
    }
}

#[test]
fn async_read_write_validate_direction_owner_and_once_only_completion() {
    let _platform = StartedPlatform::new();
    unsafe {
        type BeginWrite =
            unsafe extern "win64" fn(Object, *const u8, u32, Object, Object) -> HRESULT;
        type BeginRead = unsafe extern "win64" fn(Object, *mut u8, u32, Object, Object) -> HRESULT;
        let original = make_memory_stream();
        let first = make_adapter(original.as_ptr());
        let second = make_adapter(original.as_ptr());
        let p = first.as_ptr();
        let q = second.as_ptr();
        let (cb, calls) = make_test_callback(0);
        let callback = ComPtr::from_raw(cb).unwrap();
        assert_eq!(
            vslot::<BeginWrite>(p, 13)(p, b"QXYZ".as_ptr(), 4, callback.as_ptr(), q),
            S_OK
        );
        let write = await_result(&calls, q);
        let mut size = 0xfeed;
        assert_eq!(
            vslot::<End>(p, 11)(p, write.as_ptr(), &mut size),
            E_INVALIDARG
        );
        assert_eq!(
            vslot::<End>(q, 14)(q, write.as_ptr(), &mut size),
            E_INVALIDARG
        );
        assert_eq!(size, 0xfeed);
        assert_eq!(vslot::<End>(p, 14)(p, write.as_ptr(), &mut size), S_OK);
        assert_eq!(size, 4);
        assert_eq!(
            vslot::<End>(p, 14)(p, write.as_ptr(), &mut size),
            E_INVALIDARG
        );
        // Retain the destination even on timeout while the COM callback is pending.
        let data = Box::into_raw(Box::new([0xa5u8; 7]));
        assert_eq!(
            vslot::<BeginRead>(q, 10)(q, data.cast::<u8>().add(1), 5, cb, p),
            S_OK
        );
        let read = await_result(&calls, p);
        let data = Box::from_raw(data);
        assert_eq!(vslot::<End>(q, 11)(q, read.as_ptr(), &mut size), S_OK);
        assert_eq!(size, 4);
        assert_eq!(*data, [0xa5, b'Q', b'X', b'Y', b'Z', 0xa5, 0xa5]);
        assert_eq!(
            vslot::<End>(q, 11)(q, read.as_ptr(), &mut size),
            E_INVALIDARG
        );
        assert_eq!(MFCancelCreateFile(read.as_ptr()), MF_E_UNEXPECTED);
    }
}

#[test]
fn async_create_file_opens_through_vfs_and_discards_cancelled_results() {
    let _platform = StartedPlatform::new();
    unsafe {
        let dir = Directory::new();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\MFStreamAsync", &dir.0);
        std::fs::write(dir.0.join("read.bin"), b"async").unwrap();
        let name = to_wide_z(r"Q:\MFStreamAsync\read.bin");
        let (cb, calls) = make_test_callback(0);
        let _callback = ComPtr::from_raw(cb).unwrap();
        let state = make_memory_stream();
        for cancel in [false, true] {
            let mut cookie = null_mut();
            assert_eq!(
                MFBeginCreateFile(1, 0, 0, name.as_ptr(), cb, state.as_ptr(), &mut cookie),
                S_OK
            );
            let cookie = ComPtr::from_raw(cookie).unwrap();
            let result = await_result(&calls, state.as_ptr());
            let mut stream = null_mut();
            assert_eq!(vslot::<NoArgs>(result.as_ptr(), 4)(result.as_ptr()), S_OK);
            if cancel {
                assert_eq!(MFCancelCreateFile(cookie.as_ptr()), S_OK);
            } else {
                assert_eq!(MFEndCreateFile(result.as_ptr(), &mut stream), S_OK);
                assert_eq!(value64(stream, 4), 5);
                com_call_release(stream);
            }
            assert_eq!(
                MFEndCreateFile(result.as_ptr(), &mut stream),
                MF_E_UNEXPECTED
            );
            assert!(stream.is_null());
            assert_eq!(MFCancelCreateFile(cookie.as_ptr()), MF_E_UNEXPECTED);
        }
        let missing = to_wide_z(r"Q:\MFStreamAsync\missing.bin");
        assert_eq!(
            MFBeginCreateFile(1, 0, 0, missing.as_ptr(), cb, null_mut(), null_mut()),
            S_OK
        );
        let failed = await_result(&calls, null_mut());
        assert_eq!(
            vslot::<NoArgs>(failed.as_ptr(), 4)(failed.as_ptr()),
            FILE_NOT_FOUND
        );
        let mut stream = null_mut();
        assert_eq!(
            MFEndCreateFile(failed.as_ptr(), &mut stream),
            FILE_NOT_FOUND
        );
        assert!(stream.is_null());
    }
}

#[test]
fn asynchronous_writes_on_one_stream_advance_the_cursor_in_submission_order() {
    let _platform = StartedPlatform::new();
    unsafe {
        type Begin = unsafe extern "win64" fn(Object, *const u8, u32, Object, Object) -> HRESULT;
        static PAYLOAD: &[u8] = b"0123456789abcdef";
        let original = make_memory_stream();
        let stream = make_adapter(original.as_ptr());
        let ptr = stream.as_ptr();
        let (cb, calls) = make_test_callback(0);
        let _callback = ComPtr::from_raw(cb).unwrap();
        let begin: Begin = vslot(ptr, 13);
        for byte in PAYLOAD {
            assert_eq!(begin(ptr, byte, 1, cb, null_mut()), S_OK);
        }
        let (m, cv) = &*calls;
        let mut ready = cv
            .wait_timeout_while(m.lock().unwrap(), Duration::from_secs(5), |items| {
                items.len() < PAYLOAD.len()
            })
            .unwrap()
            .0;
        assert_eq!(ready.len(), PAYLOAD.len());
        let completed = std::mem::take(&mut *ready);
        drop(ready);
        let mut done = 0;
        for (result, state) in completed {
            assert_eq!(state, 0);
            let result = ComPtr::from_raw(result as Object).unwrap();
            assert_eq!(vslot::<End>(ptr, 14)(ptr, result.as_ptr(), &mut done), S_OK);
            assert_eq!(done, 1);
        }
        assert_eq!(value64(ptr, 6), PAYLOAD.len() as u64);
        assert_eq!(vslot::<Set64>(ptr, 7)(ptr, 0), S_OK);
        let mut data = [0u8; 16];
        assert_eq!(
            vslot::<Read>(ptr, 9)(ptr, data.as_mut_ptr(), 16, &mut done),
            S_OK
        );
        assert_eq!((done, data.as_slice()), (16, PAYLOAD));
    }
}
