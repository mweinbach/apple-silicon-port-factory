use super::*;
use crate::com::com_call_slot_raw;

unsafe fn call(object: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(object, slot, args).unwrap() as HRESULT
}

unsafe fn stream_contents(stream: LPVOID) -> Vec<u8> {
    assert_eq!(stream::seek(stream, 0, 0).unwrap(), 0);
    read_remaining(stream, 4096).unwrap()
}

const WIRE: &[u8] = b"Subject: hello\r\nContent-Type: text/plain;\r\n charset=\"utf-8\"\r\nContent-Transfer-Encoding: base64\r\n\r\nAAECAw==";
const PAYLOAD: &[u8] = &[0, 1, 2, 3];

#[test]
fn body_load_consumes_headers_only_and_saves_raw_folding() {
    unsafe {
        let mut body = ptr::null_mut();
        assert_eq!(MimeOleCreateBody(&mut body), S_OK);
        let input = memory_stream(WIRE);
        assert_eq!(call(body, 8, &[]), S_OK);
        assert_eq!(call(body, 5, &[input as u64]), S_OK);
        let header_size = WIRE.len() - 8;
        assert_eq!(stream::seek(input, 0, 1).unwrap(), header_size as u64);
        assert_eq!(call(body, 28, &[2]), S_OK);
        assert_eq!(call(body, 28, &[3]), S_OK);
        assert_eq!(call(body, 28, &[1]), S_FALSE);
        assert_eq!(call(body, 28, &[11]), MIME_E_INVALID_BODYTYPE);
        assert_eq!(
            call(
                body,
                22,
                &[b"text\0".as_ptr() as u64, b"plain\0".as_ptr() as u64]
            ),
            S_OK
        );
        let mut handle = usize::MAX;
        assert_eq!(
            call(body, 42, &[ptr::addr_of_mut!(handle) as u64]),
            MIME_E_NO_DATA
        );
        assert_eq!(handle, 0);
        let mut offset = BODYOFFSETS::default();
        assert_eq!(
            call(body, 31, &[ptr::addr_of_mut!(offset) as u64]),
            MIME_E_NO_DATA
        );
        let mut charset = ptr::null_mut();
        assert_eq!(body_get_charset(body.cast(), &mut charset), S_OK);
        let mut info: INETCSETINFO = std::mem::zeroed();
        assert_eq!(MimeOleGetCharsetInfo(charset, &mut info), S_OK);
        assert_eq!(info.cpiInternet, 65001);
        assert_eq!(
            body_set_charset(body.cast(), usize::MAX as HCHARSET, 0),
            MIME_E_INVALID_HANDLE
        );
        let output = memory_stream(&[]);
        let mut size = [0xabu8; 10];
        assert_eq!(call(body, 7, &[size.as_mut_ptr().add(1) as u64]), S_OK);
        assert_eq!(
            size.as_ptr().add(1).cast::<u64>().read_unaligned(),
            header_size as u64
        );
        assert_eq!((size[0], size[9]), (0xab, 0xab));
        assert_eq!(call(body, 6, &[output as u64, 1]), S_OK);
        assert_eq!(stream_contents(output), &WIRE[..header_size]);
        assert_eq!(com_call_release(input), 0);
        assert_eq!(com_call_release(output), 0);
        assert_eq!(com_call_release(body), 0);
    }
}

#[test]
fn message_source_and_decoded_data_have_separate_cursors_and_ownership() {
    unsafe {
        let mut message = ptr::null_mut();
        assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut message), S_OK);
        let mut len = !0u32;
        assert_eq!(message_size(message.cast(), &mut len, 0), MIME_E_NO_DATA);
        assert_eq!(len, !0u32);
        let input = memory_stream(WIRE);
        assert_eq!(call(message, 5, &[input as u64]), S_OK);
        assert_eq!(stream::seek(input, 0, 1).unwrap() as usize, WIRE.len());
        assert_eq!(com_call_release(input), 0);
        let mut body = ptr::null_mut();
        let root = usize::MAX as HBODY;
        assert_eq!(
            msg_bind_to_object(message.cast(), root, &IID_IMimeBody, &mut body),
            S_OK
        );
        let mut offset = BODYOFFSETS::default();
        assert_eq!(
            call(
                message,
                27,
                &[root as u64, ptr::addr_of_mut!(offset) as u64]
            ),
            S_OK
        );
        assert_eq!(offset.cbBodyStart as usize, WIRE.len() - 8);
        assert_eq!(offset.cbBodyEnd as usize, WIRE.len());
        assert_eq!(
            body_offsets(message.cast(), 999usize as HBODY, &mut offset),
            MIME_E_INVALID_HANDLE
        );
        assert_eq!(call(body, 28, &[2]), S_FALSE);
        let mut current = 0u32;
        assert_eq!(call(body, 32, &[ptr::addr_of_mut!(current) as u64]), S_OK);
        assert_eq!(current, 1);
        let mut full = 0u64;
        assert_eq!(call(message, 7, &[ptr::addr_of_mut!(full) as u64]), S_OK);
        assert_eq!(full, WIRE.len() as u64);
        assert_eq!(
            call(
                message,
                10,
                &[ptr::addr_of_mut!(len) as u64, COMMIT_ONLYIFDIRTY as u64]
            ),
            S_OK
        );
        assert_eq!(len as usize, WIRE.len());
        assert_eq!(call(message, 14, &[2]), E_NOTIMPL);
        assert_eq!(call(message, 14, &[4]), E_NOTIMPL);
        assert_eq!(call(body, 34, &[0, ptr::addr_of_mut!(len) as u64]), S_OK);
        assert_eq!(len as usize, PAYLOAD.len());
        let mut a: LPVOID = ptr::null_mut();
        let mut b: LPVOID = ptr::null_mut();
        assert_eq!(call(body, 36, &[0, ptr::addr_of_mut!(a) as u64]), S_OK);
        assert_eq!(call(body, 36, &[0, ptr::addr_of_mut!(b) as u64]), S_OK);
        assert_ne!(a, b);
        assert_eq!(stream::seek(a, 1, 1).unwrap(), 1);
        assert_eq!(stream::seek(b, 0, 1).unwrap(), 0);
        let mut wire = ptr::null_mut();
        assert_eq!(message_source(message.cast(), &mut wire, 0), S_OK);
        assert_eq!(stream_contents(wire), WIRE);
        let raw = memory_stream(&[]);
        assert_eq!(call(body, 35, &[10, raw as u64]), S_OK);
        assert_eq!(stream_contents(raw), b"AAECAw==");
        let bad = memory_stream(b"Content-Type: multipart/mixed; boundary=abc\r\n\r\n--abc--");
        assert_eq!(
            call(message, 5, &[bad as u64]),
            parts::MIME_E_BOUNDARY_MISMATCH
        );
        assert_eq!(com_call_release(bad), 0);
        let output = memory_stream(&[]);
        assert_eq!(call(message, 6, &[output as u64, 1]), S_OK);
        assert_eq!(stream_contents(output), WIRE);
        assert_eq!(com_call_release(message), 0);
        assert_eq!(com_call_release(body), 0);
        assert_eq!(stream_contents(a), PAYLOAD);
        assert_eq!(stream_contents(b), PAYLOAD);
        for stream in [a, b, wire, raw, output] {
            assert_eq!(com_call_release(stream), 0);
        }
    }
}

#[test]
fn set_data_retains_source_restores_position_and_detaches_before_release() {
    unsafe {
        let mut message = ptr::null_mut();
        assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut message), S_OK);
        let mut body = ptr::null_mut();
        assert_eq!(
            msg_bind_to_object(message.cast(), 1usize as HBODY, &IID_IMimeBody, &mut body),
            S_OK
        );
        let stream = memory_stream(b"one=\r\ntwo=3D3");
        let text = b"text\0".as_ptr();
        let plain = b"plain\0".as_ptr();
        assert_eq!(
            set_data(body.cast(), 3, text, plain, &IID_IUnknown, stream),
            E_INVALIDARG
        );
        assert_eq!(
            set_data(body.cast(), 2, text, plain, &IID_IStream, stream),
            E_INVALIDARG
        );
        assert_eq!(
            set_data(
                body.cast(),
                3,
                b"bad/type\0".as_ptr(),
                plain,
                &IID_IStream,
                stream
            ),
            E_INVALIDARG
        );
        assert_eq!(stream::seek(stream, 2, 1).unwrap(), 2);
        assert_eq!(
            call(
                body,
                37,
                &[
                    3,
                    text as u64,
                    plain as u64,
                    &IID_IStream as *const Guid as u64,
                    stream as u64
                ]
            ),
            S_OK
        );
        assert_eq!(call(body, 33, &[11]), E_INVALIDARG);
        assert_eq!(call(message, 4, &[]), S_OK);
        let mut raw = ptr::null_mut();
        assert_eq!(get_data(body.cast(), IET_BINARY, &mut raw), S_OK);
        assert_eq!(stream_contents(raw), b"onetwo=3");
        assert_eq!(stream::seek(stream, 0, 1).unwrap(), 2);
        assert_eq!(com_call_release(raw), 0);
        assert_eq!(call(message, 15, &[]), S_OK);
        assert_eq!(com_call_release(stream), 0);
        assert_eq!(call(message, 14, &[1]), S_OK);
        assert_eq!(call(message, 4, &[]), S_FALSE);
        assert_eq!(get_data(body.cast(), IET_BINARY, &mut raw), S_OK);
        assert_eq!(stream_contents(raw), b"onetwo=3");
        assert_eq!(com_call_release(raw), 0);
        assert_eq!(call(body, 38, &[]), S_OK);
        assert_eq!(call(body, 28, &[2]), S_OK);
        assert_eq!(call(message, 4, &[]), S_OK);
        assert_eq!(com_call_release(message), 0);
        assert_eq!(com_call_release(body), 0);
    }
}

#[test]
fn text_body_filtering_unicode_and_single_root_queries() {
    unsafe {
        let mut message = ptr::null_mut();
        assert_eq!(MimeOleCreateMessage(ptr::null_mut(), &mut message), S_OK);
        let mut found = [0xabu8; 26];
        let query = found.as_mut_ptr().add(1);
        query.cast::<LPCSTR>().write_unaligned(b"text\0".as_ptr());
        query.add(8).cast::<LPCSTR>().write_unaligned(ptr::null());
        let mut result = usize::MAX;
        let out = ptr::addr_of_mut!(result) as u64;
        assert_eq!(call(message, 23, &[query as u64, out]), S_OK);
        assert_eq!(result, 1);
        assert_eq!(query.add(16).cast::<DWORD>().read_unaligned(), 1);
        assert_eq!(query.add(20).read(), 0xab);
        assert_eq!((found[0], found[25]), (0xab, 0xab));
        assert_eq!(call(message, 24, &[query as u64, out]), MIME_E_NOT_FOUND);
        assert_eq!(result, 0);
        let mut content: LPVOID = ptr::null_mut();
        let ptr = ptr::addr_of_mut!(content) as u64;
        assert_eq!(call(message, 43, &[1, 0, ptr, out]), MIME_E_NO_DATA);
        assert_eq!(
            call(message, 43, &[3, 0, ptr, out]),
            0x800cce38u32 as HRESULT
        );
        let odd = memory_stream(&[1, 2, 3]);
        assert_eq!(
            call(message, 44, &[1, 7, 0, odd as u64, out]),
            0x800cce0au32 as HRESULT
        );
        assert_eq!(com_call_release(odd), 0);
        let text = "hello\r\ncafé ⚙";
        let bytes: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let wide = memory_stream(&bytes);
        assert_eq!(call(message, 44, &[2, 7, 0, wide as u64, out]), S_OK);
        assert_eq!(result, 1);
        assert_eq!(call(message, 44, &[1, 7, 1, wide as u64, out]), E_NOTIMPL);
        assert_eq!(result, 0);
        assert_eq!(com_call_release(wide), 0);
        assert_eq!(call(message, 43, &[1, 0, ptr, out]), MIME_E_NOT_FOUND);
        assert!(content.is_null());
        assert_eq!(call(message, 43, &[2, 7, ptr, out]), S_OK);
        assert_eq!(result, 1);
        assert_eq!(stream_contents(content), bytes);
        assert_eq!(com_call_release(content), 0);
        assert_eq!(call(message, 43, &[2, 0, ptr, out]), S_OK);
        assert_eq!(stream_contents(content), text.as_bytes());
        assert_eq!(com_call_release(content), 0);
        assert_eq!(
            MimeOleSetBodyPropA(
                message,
                1usize as HBODY,
                22usize as LPCSTR,
                0,
                b"attachment; filename=x\0".as_ptr()
            ),
            S_OK
        );
        assert_eq!(call(message, 43, &[2, 0, ptr, out]), MIME_E_NOT_FOUND);
        assert!(content.is_null());
        assert_eq!(com_call_release(message), 0);
    }
}

#[test]
fn registered_byte_stream_handles_embedded_nuls_growth_and_independent_stores() {
    unsafe {
        let create: unsafe extern "win64" fn(*mut LPVOID) -> HRESULT =
            std::mem::transmute(crate::lookup("inetcomm.dll", "MimeOleCreateByteStream").unwrap());
        assert_eq!(create(ptr::null_mut()), E_INVALIDARG);
        let mut output = [0xabu8; 10];
        let slot = output.as_mut_ptr().add(1).cast::<LPVOID>();
        assert_eq!(create(slot), S_OK);
        let first = slot.read_unaligned();
        assert_eq!(create(slot), S_OK);
        let second = slot.read_unaligned();
        assert_eq!((output[0], output[9]), (0xab, 0xab));
        assert_ne!(first, second);
        assert_eq!(stream::write(first, &[1, 0, 3, 4]), S_OK);
        assert_eq!(stream::seek(first, -1, 2).unwrap(), 3);
        assert_eq!(stream::write(first, &[7, 8]), S_OK);
        assert_eq!(stream_contents(first), [1, 0, 3, 7, 8]);
        assert_eq!(call(first, 6, &[3]), S_OK);
        assert_eq!(stream_contents(first), [1, 0, 3]);
        assert!(stream_contents(second).is_empty());
        assert_eq!(com_call_release(first), 0);
        assert_eq!(com_call_release(second), 0);
    }
}

#[repr(C)]
struct ReentrantAddRef {
    table: *const usize,
    body: Body,
    count: u32,
    status: HRESULT,
}

unsafe extern "win64" fn reenter_add(source: *mut ReentrantAddRef) -> u32 {
    (*source).count += 1;
    (*source).status = MimeOleSetPropA(
        (*source).body.cast(),
        5usize as LPCSTR,
        0,
        b"retained\0".as_ptr(),
    );
    (*source).count
}

unsafe extern "win64" fn reenter_release(source: *mut ReentrantAddRef) -> u32 {
    (*source).count -= 1;
    (*source).count
}

#[test]
fn set_data_rejects_reentrant_replacement_without_leaking_the_stream() {
    unsafe {
        static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                0,
                reenter_add as *const () as usize,
                reenter_release as *const () as usize,
            ]
        });
        let body = new_mime_body_obj(0);
        let mut source = ReentrantAddRef {
            table,
            body,
            count: 1,
            status: E_INVALIDARG,
        };
        assert_eq!(
            set_data(
                body,
                IET_BINARY,
                ptr::null(),
                ptr::null(),
                &IID_IStream,
                ptr::from_mut(&mut source).cast()
            ),
            stream::STG_E_REVERTED
        );
        assert_eq!((source.count, source.status), (1, S_OK));
        let subject = 5usize as LPCSTR;
        let bogus = b"outer\r\nHidden: x\0".as_ptr();
        assert_eq!(
            MimeOleSetPropA(body.cast(), subject, 0, bogus),
            E_INVALIDARG
        );
        let mut answer = ptr::null_mut();
        assert_eq!(MimeOleGetPropA(body.cast(), subject, 0, &mut answer), S_OK);
        assert_eq!(strings::from_ansi(answer), "retained");
        CoTaskMemFree(answer.cast());
        assert_eq!(body_is_type(body, 2), S_OK);
        assert_eq!(com_call_release(body.cast()), 0);
    }
}
