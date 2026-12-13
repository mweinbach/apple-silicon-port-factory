use super::*;
use crate::com::com_call_slot_raw;

const WIRE: &[u8] = b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed;\r\n boundary=\"top:1\"\r\n\
\r\npreface\r\n\
--top:1 \t\r\nContent-Type: multipart/alternative; boundary=inner\r\n\r\n\
--inner\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
hello=21\r\n--inner-more\r\n\
--inner\r\nContent-Type: text/html\r\n\r\n<b>x</b>\r\n\
--inner--\r\n\
--top:1\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"x;1.dat\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--top:1--\r\nepilogue";

unsafe fn load(message: Message, wire: &[u8]) -> HRESULT {
    let input = memory_stream(wire);
    let hr = message_load(message, input);
    assert_eq!(com_call_release(input), 0);
    hr
}

unsafe fn contents(source: LPVOID) -> Vec<u8> {
    let bytes = read_remaining(source, 4096).unwrap();
    assert_eq!(com_call_release(source), 0);
    bytes
}

unsafe fn prop(message: Message, handle: HBODY, name: LPCSTR) -> String {
    let mut answer = ptr::null_mut();
    assert_eq!(
        MimeOleGetBodyPropA(message.cast(), handle, name, 0, &mut answer),
        S_OK
    );
    let value = strings::from_ansi(answer);
    CoTaskMemFree(answer.cast());
    value
}

#[test]
fn immutable_nested_tree_preserves_offsets_depth_first_search_and_source_bytes() {
    unsafe {
        let message = new_mime_message_obj();
        assert_eq!(load(message, WIRE), S_OK);
        let root = usize::MAX as HBODY;
        let relative = |pivot, location| {
            let mut result = ptr::null_mut();
            assert_eq!(get_body(message, location, pivot, &mut result), S_OK);
            result
        };
        let mut n = 0;
        assert_eq!(count(message, root, 0, &mut n), S_OK);
        assert_eq!(n, 3);
        assert_eq!(count(message, root, 1, &mut n), S_OK);
        assert_eq!(n, 5);
        let branch = relative(root, 2);
        let file = relative(root, 3);
        let plain = relative(branch, 2);
        let html = relative(branch, 3);
        assert_ne!(plain, html);
        assert_eq!(relative(plain, 4), html);
        assert_eq!(relative(file, 5), branch);
        assert_eq!(relative(branch, 4), file);
        assert_eq!(relative(html, 1), branch);
        assert_eq!(relative(branch, 1), 1usize as HBODY);
        assert_eq!(count(message, branch, 1, &mut n), S_OK);
        assert_eq!(n, 3);
        assert_eq!(count(message, file, 1, &mut n), S_OK);
        assert_eq!(n, 1);
        let mut row = root;
        assert_eq!(get_body(message, 5, root, &mut row), MIME_E_NOT_FOUND);
        assert!(row.is_null());
        assert_eq!(get_body(message, 4, html, &mut row), MIME_E_NOT_FOUND);
        assert!(row.is_null());
        assert_eq!(
            get_body(message, 2, ptr::null_mut(), &mut row),
            E_INVALIDARG
        );

        let mut ids = ptr::null_mut();
        assert_eq!(attachments(message, &mut n, &mut ids), S_OK);
        assert_eq!(n, 3);
        for (i, id) in [plain, html, file].into_iter().enumerate() {
            assert_eq!(ids.add(i).read_unaligned(), id);
        }
        CoTaskMemFree(ids.cast());
        let mut query = [0xabu8; 26];
        let input = query.as_mut_ptr().add(1);
        input.cast::<LPCSTR>().write_unaligned(b"text\0".as_ptr());
        input.add(8).cast::<LPCSTR>().write_unaligned(ptr::null());
        assert_eq!(text::first(message, input.cast(), &mut row), S_OK);
        assert_eq!(row, plain);
        assert_eq!(text::next(message, input.cast(), &mut row), S_OK);
        assert_eq!(row, html);
        assert_eq!(
            text::next(message, input.cast(), &mut row),
            MIME_E_NOT_FOUND
        );
        assert!(row.is_null());
        assert_eq!((query[0], query[25]), (0xab, 0xab));

        let mut stream = ptr::null_mut();
        assert_eq!(
            text::get(message, 1, IET_BINARY, &mut stream, &mut row),
            S_OK
        );
        assert_eq!(row, plain);
        assert_eq!(contents(stream), b"hello!\r\n--inner-more");
        assert_eq!(
            text::get(message, 2, IET_BINARY, &mut stream, &mut row),
            S_OK
        );
        assert_eq!(row, html);
        assert_eq!(contents(stream), b"<b>x</b>");
        assert_eq!(msg_is_body_type(message, file, 1), S_OK);
        assert_eq!(msg_is_body_type(message, plain, 1), S_FALSE);
        assert_eq!(
            msg_is_content_type(message, file, b"application\0".as_ptr(), ptr::null()),
            S_OK
        );
        assert_eq!(
            prop(message, root, b"att:pri-content-type\0".as_ptr()),
            "multipart"
        );
        assert_eq!(prop(message, root, 42usize as LPCSTR), "top:1");
        assert_eq!(prop(message, file, 41usize as LPCSTR), "x;1.dat");
        assert_eq!(prop(message, plain, 43usize as LPCSTR), "utf-8");
        assert_eq!(prop(message, branch, 48usize as LPCSTR), "alternative");
        let mut variant: PROPVARIANT_MINI = std::mem::zeroed();
        assert_eq!(
            msg_get_body_prop(message, root, 47usize as LPCSTR, 0, &mut variant),
            S_OK
        );
        assert_eq!(variant.vt, VT_LPSTR);
        assert_eq!(strings::from_ansi(variant.val_lo as LPCSTR), "multipart");
        CoTaskMemFree(variant.val_lo as LPVOID);

        let mut odd = [0xabu8; 18];
        let ptr = odd.as_mut_ptr().add(1).cast::<BODYOFFSETS>();
        assert_eq!(body_offsets(message, file, ptr), S_OK);
        let offsets = ptr.read_unaligned();
        assert_eq!(
            &WIRE[offsets.cbBoundaryStart as usize..offsets.cbHeaderStart as usize],
            b"--top:1\r\n"
        );
        assert_eq!(
            &WIRE[offsets.cbBodyStart as usize..offsets.cbBodyEnd as usize],
            b"AAEC"
        );
        assert_eq!((odd[0], odd[17]), (0xab, 0xab));
        assert_eq!(message_source(message, &mut stream, 0), S_OK);
        assert_eq!(contents(stream), WIRE);
        assert_eq!(com_call_release(message.cast()), 0);
    }
}

#[test]
fn retained_child_and_table_cannot_invalidate_source_or_restore_stale_handles() {
    unsafe {
        let message = new_mime_message_obj();
        assert_eq!(load(message, WIRE), S_OK);
        let root = 1usize as HBODY;
        let mut id = ptr::null_mut();
        assert_eq!(get_body(message, 3, root, &mut id), S_OK);
        let mut body = ptr::null_mut();
        assert_eq!(
            msg_bind_to_object(message, id, &IID_IMimeBody, &mut body),
            S_OK
        );
        let mut table = ptr::null_mut();
        assert_eq!(
            msg_bind_to_object(message, id, &table::IID_IMimeHeaderTable, &mut table),
            S_OK
        );
        let field = b"Subject\0".as_ptr();
        let data = b"x\0".as_ptr();
        assert_eq!(
            MimeOleSetBodyPropA(message.cast(), root, field, 0, data),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            MimeOleSetBodyPropA(message.cast(), id, field, 0, data),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            body_delete_prop(body.cast(), 18usize as LPCSTR),
            STG_E_ACCESSDENIED
        );
        assert_eq!(empty(body.cast()), STG_E_ACCESSDENIED);
        assert_eq!(init_new(body.cast()), STG_E_ACCESSDENIED);
        assert_eq!(set_encoding(body.cast(), IET_7BIT), STG_E_ACCESSDENIED);
        let append = com_call_slot_raw(table, 11, &[field as u64, 0, data as u64, 1, 0]);
        assert_eq!(append.unwrap() as HRESULT, STG_E_ACCESSDENIED);
        assert_eq!(msg_is_dirty(message), S_FALSE);
        let mut stream = ptr::null_mut();
        assert_eq!(message_source(message, &mut stream, 0), S_OK);
        assert_eq!(contents(stream), WIRE);
        let wide = ((1usize << 32) | id as usize) as HBODY;
        assert_eq!(msg_is_body_type(message, wide, 1), MIME_E_INVALID_HANDLE);
        let other = new_mime_message_obj();
        assert_eq!(load(other, WIRE), S_OK);
        assert_eq!(msg_is_body_type(other, id, 1), MIME_E_INVALID_HANDLE);
        assert_eq!(com_call_release(other.cast()), 0);
        assert_eq!(load(message, b"Subject: next\r\n\r\n"), S_OK);
        assert_eq!(msg_is_body_type(message, id, 1), MIME_E_INVALID_HANDLE);
        assert_eq!(
            MimeOleSetBodyPropA(message.cast(), root, field, 0, data),
            S_OK
        );
        assert_eq!(com_call_release(message.cast()), 0);
        assert_eq!(get_data(body.cast(), IET_BINARY, &mut stream), S_OK);
        assert_eq!(contents(stream), [0, 1, 2]);
        assert_eq!(com_call_release(table), 0);
        assert_eq!(com_call_release(body), 0);
    }
}

fn nested(levels: usize) -> Vec<u8> {
    let mut wire = String::new();
    for level in 0..levels {
        wire.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=b{level}\r\n\r\n--b{level}\r\n"
        ));
    }
    wire.push_str("\r\nleaf");
    for level in (0..levels).rev() {
        wire.push_str(&format!("\r\n--b{level}--"));
    }
    wire.into_bytes()
}

#[test]
fn malformed_headers_and_boundaries_do_not_replace_the_prior_tree() {
    unsafe {
        let message = new_mime_message_obj();
        assert_eq!(load(message, WIRE), S_OK);
        for (wire, status) in [
            ("Content-Type: multipart/mixed\r\n\r\n", MIME_E_BOUNDARY_MISMATCH),
            ("Content-Type: multipart/mixed; boundary=x; boundary=y\r\n\r\n", MIME_E_BOUNDARY_MISMATCH),
            ("Content-Type: multipart/mixed; boundary=\"x \"\r\n\r\n", MIME_E_BOUNDARY_MISMATCH),
            ("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n\r\nunfinished", MIME_E_BOUNDARY_MISMATCH),
            ("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nBad header: z\r\n\r\nstuff\r\n--x--", MIME_E_INVALID_HEADER_NAME),
            ("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n bad\r\n\r\nstuff\r\n--x--", MIME_E_INVALID_HEADER_NAME),
            ("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nMissing separator\r\n--x--", MIME_E_INVALID_HEADER_NAME),
            ("Content-Type: multipart/mixed; boundary=x\r\nContent-Transfer-Encoding: base64\r\n\r\n", MIME_E_INVALID_ENCTYPE),
        ] {
            assert_eq!(load(message, wire.as_bytes()), status);
        }
        let mut source = ptr::null_mut();
        assert_eq!(message_source(message, &mut source, 0), S_OK);
        assert_eq!(contents(source), WIRE);
        assert_eq!(com_call_release(message.cast()), 0);
    }
}

#[test]
fn multipart_limits_bound_bytes_entries_depth_and_scan_work() {
    unsafe {
        let message = new_mime_message_obj();
        assert_eq!(load(message, &nested(MAX_DEPTH)), S_OK);
        assert_eq!(load(message, &nested(MAX_DEPTH + 1)), E_OUTOFMEMORY);
        let mut n = 0;
        assert_eq!(count(message, 1usize as HBODY, 1, &mut n), S_OK);
        assert_eq!(n as usize, MAX_DEPTH + 1);
        let wire = format!(
            "Content-Type: multipart/mixed; boundary=x\r\n\r\n{}--x--",
            "--x\r\n\r\nx\r\n".repeat(MAX_PARTS + 1)
        );
        assert_eq!(load(message, wire.as_bytes()), E_OUTOFMEMORY);
        let fields = "X: a\r\n".repeat(4097);
        assert_eq!(
            stream::parse(0, fields.as_bytes()).err(),
            Some(MIME_E_BUFFER_TOO_SMALL)
        );
        let oversized = vec![b'a'; strings::DEFAULT_MAX_STR_LEN + 1];
        assert_eq!(header_block(&oversized), Err(MIME_E_BUFFER_TOO_SMALL));
        let small = memory_stream(b"abcd");
        assert_eq!(read_remaining(small, 3), Err(E_OUTOFMEMORY));
        assert_eq!(com_call_release(small), 0);
        let mut builder = Builder {
            bytes: Arc::new(b"--x\r\n\r\nx\r\n--x--".to_vec()),
            parts: Parts::default(),
            base: 0,
            header_bytes: 0,
            fields: 0,
            scanned: MAX_SCAN,
        };
        assert_eq!(
            builder.descend(ROOT, 1, 0, builder.bytes.len(), "--x"),
            Err(E_OUTOFMEMORY)
        );
        builder.scanned = 0;
        builder.header_bytes = MAX_HEADER_BYTES;
        assert_eq!(
            builder.descend(ROOT, 1, 0, builder.bytes.len(), "--x"),
            Err(MIME_E_BUFFER_TOO_SMALL)
        );
        assert_eq!(com_call_release(message.cast()), 0);
    }
}
