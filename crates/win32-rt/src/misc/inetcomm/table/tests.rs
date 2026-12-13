use super::*;
use crate::com::com_call_slot_raw;

unsafe fn create() -> Object {
    let ctor: unsafe extern "win64" fn(*mut LPVOID) -> HRESULT =
        std::mem::transmute(crate::lookup("inetcomm.dll", "MimeOleCreateHeaderTable").unwrap());
    assert_eq!(ctor(ptr::null_mut()), E_INVALIDARG);
    let mut table = ptr::null_mut();
    assert_eq!(ctor(&mut table), S_OK);
    assert!(!table.is_null());
    table.cast()
}

unsafe fn append_raw(table: Object, bytes: &[u8]) -> HANDLE {
    let mut row = ptr::null_mut();
    assert_eq!(
        append(
            table,
            ptr::null(),
            HTF_NAMEINDATA,
            bytes.as_ptr(),
            bytes.len() as ULONG,
            &mut row
        ),
        S_OK
    );
    assert!(!row.is_null());
    row
}

#[test]
fn checked_operations_keep_canonical_order_and_offsets() {
    unsafe {
        let table = create();
        assert_eq!(dirty(table), S_FALSE);
        assert_eq!(class_id(table, ptr::null_mut()), E_POINTER);
        let mut unavailable = IID_IMimeHeaderTable;
        assert_eq!(class_id(table, &mut unavailable), E_NOTIMPL);
        assert_eq!(unavailable, IID_IMimeHeaderTable);
        let a = append_raw(table, b"Subject: first");
        let b = append_raw(table, b"Received: relay");
        let c = append_raw(table, b"Received: last");
        assert_ne!(b, c);
        assert_eq!(dirty(table), S_OK);
        let mut size = 0;
        assert_eq!(count(table, b"rEcEiVed\0".as_ptr(), &mut size), S_OK);
        assert_eq!(size, 2);
        let mut key = FindHeader {
            name: b"Received\0".as_ptr(),
            cursor: !0,
        };
        let mut found = ptr::null_mut();
        assert_eq!(find_first(table, &mut key, &mut found), S_OK);
        assert_eq!(found, b);
        assert_eq!(find_next(table, &mut key, &mut found), S_OK);
        assert_eq!(found, c);
        assert_eq!(find_next(table, &mut key, &mut found), MIME_E_NOT_FOUND);
        assert!(found.is_null());
        assert_eq!(
            set(table, a, 1, b"broken".as_ptr(), 6),
            MIME_E_INVALID_HEADER_NAME
        );
        assert_eq!(set(table, a, 0, ptr::null(), 1), E_INVALIDARG);
        assert_eq!(set(table, a, 0, b"x\r\nB: bad".as_ptr(), 9), E_INVALIDARG);
        assert_eq!(
            set(table, a, 2, b"x".as_ptr(), 1),
            MIME_E_INVALID_ITEM_FLAGS
        );
        assert_eq!(set(table, a, 1, b"Foo:bar123".as_ptr(), 7), S_OK);
        let mut bytes = [0xabu8; 18];
        let row_info = bytes.as_mut_ptr().add(1).cast::<RowInfo>();
        assert_eq!(info(table, b, row_info), S_OK);
        assert_eq!(
            row_info.read_unaligned(),
            RowInfo {
                number: 2,
                start: 9,
                colon: 17,
                end: 26
            }
        );
        assert_eq!(bytes[0], 0xab);
        assert_eq!(bytes[17], 0xab);
        assert_eq!(number(table, c, 0), S_OK);
        assert_eq!(find_first(table, &mut key, &mut found), S_OK);
        assert_eq!(found, c);
        let mut data = ptr::null_mut();
        assert_eq!(get(table, a, 1, &mut data, &mut size), S_OK);
        assert_eq!(size, 7);
        assert_eq!(strings::from_ansi(data), "Foo:bar");
        let mut other = ptr::null_mut();
        assert_eq!(clone_table(table, &mut other), S_OK);
        assert_eq!(delete(other.cast(), a), MIME_E_INVALID_HANDLE);
        assert_eq!(delete(table, a), S_OK);
        assert_eq!(delete(table, a), MIME_E_INVALID_HANDLE);
        assert_eq!(count(other.cast(), ptr::null(), &mut size), S_OK);
        assert_eq!(size, 3);
        assert_eq!(count(table, ptr::null(), &mut size), S_OK);
        assert_eq!(size, 2);
        assert_eq!(com_call_release(other), 0);
        assert_eq!(com_call_release(table.cast()), 0);
        assert_eq!(strings::from_ansi(data), "Foo:bar");
        CoTaskMemFree(data.cast());
    }
}

#[test]
fn body_and_table_share_one_store_across_independent_references() {
    unsafe {
        let mut body = ptr::null_mut();
        assert_eq!(MimeOleCreateBody(&mut body), S_OK);
        let mut raw = ptr::null_mut();
        assert_eq!(
            body_bind_to_object(body.cast(), &IID_IMimeHeaderTable, &mut raw),
            S_OK
        );
        let table = raw.cast();
        let first = append_raw(table, b"Subject: =?utf-8?Q?caf=C3=A9?=");
        let mut text = ptr::null_mut();
        assert_eq!(MimeOleGetPropW(body, 5usize as LPCSTR, 0, &mut text), S_OK);
        assert_eq!(strings::from_wide(text), "café");
        CoTaskMemFree(text.cast());
        assert_eq!(
            MimeOleSetPropA(body, 5usize as LPCSTR, 0, b"replacement\0".as_ptr()),
            S_OK
        );
        let mut bytes = ptr::null_mut();
        assert_eq!(get(table, first, 0, &mut bytes, ptr::null_mut()), S_OK);
        assert_eq!(strings::from_ansi(bytes), "replacement");
        CoTaskMemFree(bytes.cast());
        assert_eq!(com_call_release(body), 1);
        let mut ps = ptr::null_mut();
        assert_eq!(bind(table, &IID_IMimePropertySet, &mut ps), S_OK);
        assert_eq!(com_call_release(raw), 0);
        assert_eq!(
            MimeOleGetPropA(ps, b"subject\0".as_ptr(), 0, &mut bytes),
            S_OK
        );
        assert_eq!(strings::from_ansi(bytes), "replacement");
        CoTaskMemFree(bytes.cast());
        assert_eq!(com_call_release(ps), 0);
    }
}

#[repr(C)]
struct TestStream {
    vtable: *const usize,
    bytes: Vec<u8>,
    position: usize,
    seekable: bool,
    partial_write: bool,
    reenter: Object,
}

unsafe extern "win64" fn read_stream(
    obj: *mut TestStream,
    data: *mut u8,
    count: ULONG,
    read: *mut ULONG,
) -> HRESULT {
    let s = &mut *obj;
    let n = (count as usize).min(s.bytes.len().saturating_sub(s.position));
    if n > 0 {
        ptr::copy_nonoverlapping(s.bytes.as_ptr().add(s.position), data, n);
    }
    read.write_unaligned(n as ULONG);
    s.position += n;
    if n == count as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn write_stream(
    obj: *mut TestStream,
    data: *const u8,
    count: ULONG,
    written: *mut ULONG,
) -> HRESULT {
    let s = &mut *obj;
    let n = count.saturating_sub(ULONG::from(s.partial_write));
    s.bytes
        .extend_from_slice(std::slice::from_raw_parts(data, n as usize));
    written.write_unaligned(n);
    if !s.reenter.is_null() {
        let _ = append(
            s.reenter,
            b"Reentry\0".as_ptr(),
            0,
            b"x".as_ptr(),
            1,
            ptr::null_mut(),
        );
    }
    S_OK
}

unsafe extern "win64" fn seek_stream(
    obj: *mut TestStream,
    delta: i64,
    origin: DWORD,
    offset: *mut u64,
) -> HRESULT {
    let s = &mut *obj;
    if !s.seekable || origin != 1 {
        return E_NOTIMPL;
    }
    let Some(position) = s.position.checked_add_signed(delta as isize) else {
        return E_INVALIDARG;
    };
    s.position = position;
    offset.write_unaligned(position as u64);
    S_OK
}

impl TestStream {
    fn new(bytes: &[u8]) -> Self {
        static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
        let vtable = register_vtable_once(&VTABLE, || {
            [
                0,
                0,
                0,
                read_stream as *const () as usize,
                write_stream as *const () as usize,
                seek_stream as *const () as usize,
            ]
        });
        Self {
            vtable,
            bytes: bytes.to_vec(),
            position: 0,
            seekable: true,
            partial_write: false,
            reenter: ptr::null_mut(),
        }
    }
    fn raw(&mut self) -> LPVOID {
        ptr::from_mut(self).cast()
    }
}

#[test]
fn persistence_stops_at_body_and_handles_reentrant_and_short_writes() {
    unsafe {
        let original = b"X-A:1\r\nSubject: caf\r\n e\r\n\r\n";
        for seekable in [true, false] {
            let table = create();
            let mut fixture = TestStream::new(original);
            fixture.bytes.extend_from_slice(b"Payload");
            fixture.seekable = seekable;
            assert_eq!(stream::load(table, fixture.raw()), S_OK);
            assert_eq!(fixture.position, original.len());
            assert_eq!(dirty(table), S_FALSE);
            let mut size = 0;
            assert_eq!(stream::size(table, &mut size), S_OK);
            assert_eq!(size as usize, original.len());
            let mut invalid = TestStream::new(b"missing colon\r\n\r\n");
            assert_eq!(
                stream::load(table, invalid.raw()),
                MIME_E_INVALID_HEADER_NAME
            );
            let mut target = TestStream::new(&[]);
            assert_eq!(stream::save(table, target.raw(), FALSE), S_OK);
            assert_eq!(target.bytes, original);
            append_raw(table, b"X-Another: 2");
            target.partial_write = true;
            assert_eq!(
                stream::save(table, target.raw(), TRUE),
                0x8003001du32 as HRESULT
            );
            assert_eq!(dirty(table), S_OK);
            target.partial_write = false;
            target.reenter = table;
            assert_eq!(stream::save(table, target.raw(), TRUE), S_OK);
            assert_eq!(dirty(table), S_OK);
            target.reenter = ptr::null_mut();
            assert_eq!(stream::save(table, target.raw(), TRUE), S_OK);
            assert_eq!(dirty(table), S_FALSE);
            assert_eq!(com_call_release(table.cast()), 0);
        }
    }
}

#[test]
fn filtered_snapshot_clone_and_allocator_release() {
    unsafe {
        let table = create();
        append_raw(table, b"Subject: first");
        let a = append_raw(table, b"Received: one");
        let b = append_raw(table, b"Received: two");
        let mut rows: LPVOID = ptr::null_mut();
        let name = b"received\0".as_ptr();
        assert_eq!(enumeration::enumerate(table, name, 0, &mut rows), S_OK);
        let mut only: LPVOID = ptr::null_mut();
        assert_eq!(
            enumeration::enumerate(table, name, HTF_ENUMHANDLESONLY, &mut only),
            S_OK
        );
        assert_eq!(delete(table, b), S_OK);
        assert_eq!(com_call_release(table.cast()), 0);
        let call = |obj, slot, args: &[u64]| com_call_slot_raw(obj, slot, args).unwrap() as HRESULT;
        let mut fetched = 0u32;
        let count = ptr::addr_of_mut!(fetched) as u64;
        assert_eq!(call(rows, 7, &[count]), S_OK);
        assert_eq!(fetched, 2);
        assert_eq!(call(rows, 4, &[1]), S_OK);
        let mut cloned: LPVOID = ptr::null_mut();
        assert_eq!(call(rows, 6, &[ptr::addr_of_mut!(cloned) as u64]), S_OK);
        assert_eq!(call(rows, 4, &[2]), S_FALSE);
        assert_eq!(call(rows, 5, &[]), S_OK);
        let mut raw = [0xabu8; 82];
        let out = raw.as_mut_ptr().add(1);
        assert_eq!(call(cloned, 3, &[2, out as u64, count]), S_FALSE);
        assert_eq!(fetched, 1);
        assert_eq!(out.cast::<HANDLE>().read_unaligned(), b);
        let header = out.add(8).cast::<LPSTR>().read_unaligned();
        let data = out.add(16).cast::<LPSTR>().read_unaligned();
        assert_eq!(strings::from_ansi(header), "Received");
        assert_eq!(strings::from_ansi(data), "two");
        assert_eq!(out.add(24).cast::<ULONG>().read_unaligned(), 3);
        assert_eq!(out.add(28).read(), 0xab);
        assert_eq!(out.add(40).read(), 0xab);
        let mut allocator = ptr::null_mut();
        assert_eq!(MimeOleGetAllocator(&mut allocator), S_OK);
        assert_eq!(call(allocator, 13, &[1, out as u64, 0]), S_OK);
        assert!(out.add(8).cast::<LPSTR>().read_unaligned().is_null());
        assert_eq!(call(only, 3, &[2, out as u64, count]), S_OK);
        assert_eq!(fetched, 2);
        assert_eq!(out.cast::<HANDLE>().read_unaligned(), a);
        assert_eq!(out.add(40).cast::<HANDLE>().read_unaligned(), b);
        assert!(out.add(16).cast::<LPSTR>().read_unaligned().is_null());
        assert_eq!(call(rows, 3, &[2, out as u64, count]), S_OK);
        assert_eq!(call(allocator, 13, &[2, out as u64, 0]), S_OK);
        assert_eq!(raw[0], 0xab);
        assert_eq!(raw[81], 0xab);
        com_call_release(allocator);
        assert_eq!(com_call_release(cloned), 0);
        assert_eq!(com_call_release(rows), 0);
        assert_eq!(com_call_release(only), 0);
    }
}

#[test]
fn property_enumerator_uses_header_handles_and_retains_name_snapshots() {
    unsafe {
        let table = create();
        let a = append_raw(table, b"Subject: one");
        let b = append_raw(table, b"Received: two");
        let mut body = ptr::null_mut();
        assert_eq!(bind(table, &IID_IMimePropertySet, &mut body), S_OK);
        let mut enumerator: LPVOID = ptr::null_mut();
        let mut unnamed: LPVOID = ptr::null_mut();
        assert_eq!(
            enumerate_properties(body.cast(), 2, &mut enumerator),
            properties::MIME_E_INVALID_PROP_FLAGS
        );
        assert_eq!(
            com_call_slot_raw(body, 27, &[0, ptr::addr_of_mut!(enumerator) as u64]),
            Some(0)
        );
        assert_eq!(enumerate_properties(body.cast(), 1, &mut unnamed), S_OK);
        assert_eq!(delete(table, a), S_OK);
        assert_eq!(com_call_release(body), 1);
        assert_eq!(com_call_release(table.cast()), 0);
        let mut array = [0xabu8; 50];
        let records = array.as_mut_ptr().add(1);
        let mut n = 0u32;
        let args = [3, records as u64, ptr::addr_of_mut!(n) as u64];
        assert_eq!(
            com_call_slot_raw(enumerator, 3, &args),
            Some(S_FALSE as u64)
        );
        assert_eq!(n, 2);
        for (index, (name, id, handle)) in [("Subject", 5, a), ("Received", 13, b)]
            .into_iter()
            .enumerate()
        {
            let row = records.add(index * 24);
            assert_eq!(
                strings::from_ansi(row.cast::<LPSTR>().read_unaligned()),
                name
            );
            assert_eq!(row.add(8).cast::<HANDLE>().read_unaligned(), handle);
            assert_eq!(row.add(16).cast::<DWORD>().read_unaligned(), id);
            assert_eq!(row.add(20).read(), 0xab);
        }
        let mut alloc = ptr::null_mut();
        assert_eq!(MimeOleGetAllocator(&mut alloc), S_OK);
        assert_eq!(
            com_call_slot_raw(alloc, 14, &[2, records as u64, 0]),
            Some(0)
        );
        assert_eq!(com_call_slot_raw(unnamed, 3, &args), Some(S_FALSE as u64));
        assert_eq!(n, 2);
        assert!(records.cast::<LPSTR>().read_unaligned().is_null());
        assert_eq!(records.add(16).cast::<DWORD>().read_unaligned(), 5);
        assert_eq!(records.add(40).cast::<DWORD>().read_unaligned(), 13);
        assert_eq!((array[0], array[49]), (0xab, 0xab));
        assert_eq!(com_call_release(unnamed), 0);
        assert_eq!(com_call_release(enumerator), 0);
        com_call_release(alloc);
    }
}
