use super::*;
use std::ptr::null_mut;

#[test]
fn webdav_uses_resource_options_and_never_follows_redirects() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for response in [
            "103 Early Hints\r\nDAV: hints\r\n\r\nHTTP/1.1 200 OK\r\nDAV: 1, 2\r\ndAv: <urn:dav:a,b>",
            "204 No Content\r\nDAV: 12",
            "302 Redirect\r\nLocation: https://foreign.invalid/path\r\nDAV: 2",
        ] {
            let (mut socket, addr) = listener.accept().unwrap();
            assert!(addr.ip().is_loopback());
            let (line, headers, body) = read_http_request(&mut socket);
            assert_eq!(line, "OPTIONS /path?query HTTP/1.1");
            assert!(body.is_empty());
            assert_eq!(headers, [
                ("Host".to_owned(), format!("localhost:{port}")),
                ("Connection".to_owned(), "close".to_owned())
            ]);
            write!(socket,"HTTP/1.1 {response}\r\n\r\n").unwrap();
        }
    });
    let url = format!("http://localhost:{port}/path?query#fragment");
    let wide = wide_z(&url);
    let narrow = format!("{url}\0");
    let mut result = [0x6bu8; 6];
    unsafe {
        let found = result.as_mut_ptr().add(1).cast::<BOOL>();
        assert_eq!(
            check_dav_w(
                wide.as_ptr(),
                wide_z("<urn:dav:a,b>").as_ptr(),
                found,
                null_mut(),
                null_mut()
            ),
            TRUE
        );
        assert_eq!(found.read_unaligned(), TRUE);
        assert_eq!(
            check_dav_a(
                narrow.as_ptr(),
                b"2\0".as_ptr(),
                found,
                null_mut(),
                null_mut()
            ),
            TRUE
        );
        assert_eq!(found.read_unaligned(), FALSE);
        found.write_unaligned(53);
        assert_eq!(
            check_dav_w(
                wide.as_ptr(),
                wide_z("2").as_ptr(),
                found,
                null_mut(),
                null_mut()
            ),
            FALSE
        );
        assert_eq!(found.read_unaligned(), 53);
        assert_eq!((result[0], result[5]), (0x6b, 0x6b));
    }
    server.join().unwrap();
}

#[test]
fn webdav_rejects_bad_arguments_and_observes_offline_mode() {
    let _guard = OFFLINE_ENV_LOCK.write().unwrap();
    let _offline = OfflineGuard::set("1");
    let mut result = 42;
    unsafe {
        for (url, token, error) in [
            ("http://localhost/", "", err::ERROR_INVALID_PARAMETER),
            ("http://localhost/", "1,2", err::ERROR_INVALID_PARAMETER),
            ("http://@localhost/", "1", 12005),
            ("http://localhost/\r\nbad", "1", 12005),
            ("http://outside.invalid/", "1", err::ERROR_NOT_SUPPORTED),
            ("http://127.0.0.1/", "1", ERROR_WINHTTP_CANNOT_CONNECT),
        ] {
            assert_eq!(
                check_dav_w(
                    wide_z(url).as_ptr(),
                    wide_z(token).as_ptr(),
                    &mut result,
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!((crate::teb::last_error(), result), (error, 42));
        }
    }
}
