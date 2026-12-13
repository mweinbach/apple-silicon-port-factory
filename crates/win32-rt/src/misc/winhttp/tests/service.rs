use super::*;
use crate::misc::wininet as inet;
use std::io::{BufRead, BufReader};
use std::ptr::{null, null_mut};

fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
    let (socket, peer) = listener.accept().unwrap();
    assert!(peer.ip().is_loopback());
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    BufReader::new(socket)
}

fn exchange(peer: &mut BufReader<TcpStream>, expected: &str, response: &str) {
    let mut packet = String::new();
    peer.read_line(&mut packet).unwrap();
    assert_eq!(packet, format!("{expected}\r\n"));
    peer.get_mut().write_all(response.as_bytes()).unwrap();
}

fn data_channel(peer: &mut BufReader<TcpStream>, mode: &str, command: &str) -> TcpStream {
    exchange(peer, mode, "200 TYPE\r\n");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    exchange(peer, "EPSV", &format!("229 passive (|||{port}|)\r\n"));
    let stream = accept(&listener).into_inner();
    exchange(peer, command, "150 opening\r\n");
    stream
}

unsafe fn check_type(handle: usize, expected: u32) {
    assert_ne!(handle, 0);
    let mut kind = 0u32;
    let mut bytes = 4;
    assert_eq!(
        InternetQueryOptionA(handle, 9, std::ptr::addr_of_mut!(kind).cast(), &mut bytes),
        TRUE
    );
    assert_eq!((kind, bytes), (expected, 4));
}

unsafe fn check_body(handle: usize, expected: &[u8]) {
    let mut size = 0;
    assert_eq!(InternetQueryDataAvailable(handle, &mut size, 0, 0), TRUE);
    assert_eq!(size as usize, expected.len());
    let mut bytes = [0xf5; 16];
    let mut offset = 0;
    loop {
        assert_eq!(
            InternetReadFile(handle, bytes.as_mut_ptr().add(offset), 2, &mut size),
            TRUE
        );
        if size == 0 {
            break;
        }
        offset += size as usize;
    }
    assert_eq!(&bytes[..offset], expected);
    assert_eq!(bytes[offset], 0xf5);
}

#[test]
fn passive_ftp_runs_directory_stream_upload_and_extended_error_roundtrip() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut peer = accept(&listener);
        peer.get_mut()
            .write_all(b"220-welcome\r\n220 ready\r\n")
            .unwrap();
        exchange(&mut peer, "USER anonymous", "331 anonymous\r\n");
        exchange(&mut peer, "PASS anonymous@", "230 ready\r\n");
        exchange(&mut peer, "PWD", "257 \"/dir\" current\r\n");
        exchange(&mut peer, "PWD", "257 \"/dir\" current\r\n");
        exchange(&mut peer, "CWD /sub", "250 changed\r\n");
        exchange(&mut peer, "MKD temp", "257 \"temp\" created\r\n");
        exchange(&mut peer, "RNFR a", "350 ready\r\n");
        exchange(&mut peer, "RNTO b", "250 renamed\r\n");
        exchange(&mut peer, "DELE b", "250 deleted\r\n");
        exchange(&mut peer, "RMD temp", "250 removed\r\n");
        exchange(&mut peer, "NOOP", "200 OK\r\n");
        exchange(&mut peer, "DELE missing", "550 missing\r\n");
        let mut data = data_channel(&mut peer, "TYPE A", "MLSD");
        data.write_all(b"type=file;size=5; file.txt\r\ntype=dir; folder\r\n")
            .unwrap();
        drop(data);
        peer.get_mut().write_all(b"226 complete\r\n").unwrap();
        let mut data = data_channel(&mut peer, "TYPE I", "RETR file.txt");
        data.write_all(b"abc\0e").unwrap();
        drop(data);
        peer.get_mut().write_all(b"226 complete\r\n").unwrap();
        let mut data = data_channel(&mut peer, "TYPE I", "STOR upload");
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"hello");
        peer.get_mut().write_all(b"226 complete\r\n").unwrap();
    });
    unsafe {
        let root = InternetOpenA(null(), 1, null(), null(), 0);
        let ftp = InternetConnectW(
            root,
            wide_z("localhost").as_ptr(),
            port,
            null(),
            null(),
            1,
            0x0800_0000,
            7,
        );
        check_type(ftp, 2);
        let mut count = 4;
        let mut chars = [0xb6; 8];
        assert_eq!(
            inet::FtpGetCurrentDirectoryA(ftp, chars.as_mut_ptr(), &mut count),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(count, 5);
        assert_eq!(chars, [0xb6; 8]);
        assert_eq!(
            inet::FtpGetCurrentDirectoryA(ftp, chars.as_mut_ptr(), &mut count),
            TRUE
        );
        assert_eq!((&chars[..5], count), (&b"/dir\0"[..], 4));
        assert_eq!(inet::FtpSetCurrentDirectoryA(ftp, b"/sub\0".as_ptr()), TRUE);
        assert_eq!(
            inet::FtpCreateDirectoryW(ftp, wide_z("temp").as_ptr()),
            TRUE
        );
        assert_eq!(
            inet::FtpRenameFileA(ftp, b"a\0".as_ptr(), b"b\0".as_ptr()),
            TRUE
        );
        assert_eq!(inet::FtpDeleteFileW(ftp, wide_z("b").as_ptr()), TRUE);
        assert_eq!(inet::FtpRemoveDirectoryA(ftp, b"temp\0".as_ptr()), TRUE);
        assert_eq!(
            inet::FtpCommandA(ftp, FALSE, 0, b"NOOP\r\nPWD\0".as_ptr(), 0, null_mut()),
            FALSE
        );
        assert_eq!(
            inet::FtpCommandA(ftp, FALSE, 0, b"NOOP\0".as_ptr(), 0, null_mut()),
            TRUE
        );
        assert_eq!(inet::FtpDeleteFileA(ftp, b"missing\0".as_ptr()), FALSE);
        assert_eq!(crate::teb::last_error(), 12003);
        let mut error = 0xaaaa;
        assert_eq!(
            inet::InternetGetLastResponseInfoW(&mut error, null_mut(), &mut count),
            FALSE
        );
        assert_eq!((error, count), (0xaaaa, 12));
        let mut reply = [0u16; 12];
        assert_eq!(
            inet::InternetGetLastResponseInfoW(&mut error, reply.as_mut_ptr(), &mut count),
            TRUE
        );
        assert_eq!((error, count), (12003, 11));
        assert_eq!(reply.to_vec(), wide_z("550 missing"));
        let mut item = [0x55; 594];
        let out = item.as_mut_ptr().add(1);
        let listing = inet::FtpFindFirstFileA(ftp, null(), out, 0, 0);
        check_type(listing, 5);
        assert_eq!(&item[45..54], b"file.txt\0");
        assert_eq!((item[0], item[33], item[321]), (0x55, 5, 0x55));
        assert_eq!(inet::InternetFindNextFileW(listing, out), TRUE);
        assert_eq!(
            (item[1], item[45], item[46], item[593]),
            (0x10, b'f', 0, 0x55)
        );
        let before = item;
        assert_eq!(inet::InternetFindNextFileA(listing, out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
        assert_eq!(item, before);
        assert_eq!(InternetCloseHandle(listing), TRUE);
        let read = inet::FtpOpenFileW(ftp, wide_z("file.txt").as_ptr(), 0x8000_0000, 2, 0);
        check_type(read, 7);
        let mut high = u32::MAX;
        assert_eq!(inet::FtpGetFileSize(read, &mut high), 5);
        assert_eq!(high, 0);
        assert_eq!(inet::FtpDeleteFileA(ftp, b"forbidden\0".as_ptr()), FALSE);
        assert_eq!(crate::teb::last_error(), 12110);
        check_body(read, b"abc\0e");
        assert_eq!(InternetCloseHandle(read), TRUE);
        let write = inet::FtpOpenFileA(ftp, b"upload\0".as_ptr(), 0x4000_0000, 2, 0);
        check_type(write, 7);
        assert_eq!(
            InternetWriteFile(write, b"hello".as_ptr(), 5, &mut count),
            TRUE
        );
        assert_eq!(count, 5);
        assert_eq!(InternetCloseHandle(root), TRUE);
        assert_eq!(InternetCloseHandle(write), FALSE);
        assert_eq!(InternetCloseHandle(ftp), FALSE);
    }
    server.join().unwrap();
}

#[test]
fn gopher_menu_text_plus_and_origin_boundaries_roundtrip() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let text = format!("0text\t/doc\tlocalhost\t{port}\t+\r\n");
    let dir = format!("1folder\t/folder\t127.0.0.1\t{port}\r\n");
    let menu = format!("{text}{dir}.\r\n");
    let server = std::thread::spawn(move || {
        exchange(&mut accept(&listener), "", &menu);
        exchange(&mut accept(&listener), "/doc", "one\r\n..two\r\n.\r\n");
        exchange(
            &mut accept(&listener),
            "/doc\t!+ADMIN",
            "+-1\r\n+ADMIN:\r\n TTL: 20\r\n.\r\n",
        );
    });
    unsafe {
        let root = InternetOpenA(null(), 1, null(), null(), 0);
        let host = b"127.0.0.1\0".as_ptr();
        let session = InternetConnectA(root, host, port, null(), null(), 2, 0, 44);
        check_type(session, 3);
        let mut data = [0xb6; 1590];
        let out = data.as_mut_ptr().add(1);
        let listing = inet::GopherFindFirstFileW(session, null(), null(), out, 0, 1);
        check_type(listing, 9);
        assert_eq!(
            (data[0], data[1], data[2], data[261], data[264], data[1589]),
            (0xb6, b't', 0, 1, 128, 0xb6)
        );
        assert_eq!(strings::read_wide_z(out.add(280).cast(), 654), text);
        assert_eq!(inet::InternetFindNextFileA(listing, out), TRUE);
        assert_eq!(strings::read_ansi_z(out.add(152), 654), dir);
        assert_eq!(
            inet::GopherOpenFileA(session, out.add(152), null(), 0, 0),
            0
        );
        assert_eq!(crate::teb::last_error(), 12131);
        let foreign = wide_z("0entry\t/other\t192.0.2.1\t70\r\n");
        assert_eq!(
            inet::GopherOpenFileW(session, foreign.as_ptr(), null(), 0, 0),
            0
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let item = wide_z(&text);
        let file = inet::GopherOpenFileW(session, item.as_ptr(), null(), 0, 0);
        check_type(file, 11);
        check_body(file, b"one\r\n.two\r\n");
        let mut count = 0xaaaa;
        let mut attr = [0xaaaa; 258];
        assert_eq!(
            inet::GopherGetAttributeW(
                session,
                item.as_ptr(),
                null(),
                attr.as_mut_ptr().cast(),
                255,
                &mut count,
                0,
                0
            ),
            FALSE
        );
        assert_eq!((count, attr[0]), (0xaaaa, 0xaaaa));
        assert_eq!(
            inet::GopherGetAttributeW(
                session,
                item.as_ptr(),
                wide_z("ADMIN").as_ptr(),
                attr.as_mut_ptr().cast(),
                256,
                &mut count,
                0,
                0
            ),
            TRUE
        );
        assert_eq!(
            strings::read_wide_z(attr.as_ptr(), 256),
            "+ADMIN:\r\n TTL: 20\r\n"
        );
        assert_eq!(attr[count as usize + 1], 0xaaaa);
        assert_eq!(InternetCloseHandle(root), TRUE);
        assert_eq!(InternetCloseHandle(listing), FALSE);
        assert_eq!(InternetCloseHandle(file), FALSE);
    }
    server.join().unwrap();
}

#[test]
fn mixed_ftp_file_names_round_trip_wide_guest_temp_and_narrow_remote() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let dir = crate::process::get_env("TMP")
        .or_else(|| crate::process::get_env("TEMP"))
        .unwrap_or_else(|| r"C:\Windows\Temp".into());
    let dir = crate::path::absolute(&dir)
        .trim_end_matches('\\')
        .to_string();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp = std::env::temp_dir().join(format!("ftp-ex-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&temp).unwrap();
    let _mount = crate::path::tests::scoped_mount_for_test(&dir, &temp);
    let name = wide_z(&format!(r"{dir}\{nonce}-例.txt"));
    let stored = temp.join(format!("{nonce}-例.txt"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut peer = accept(&listener);
        peer.get_mut().write_all(b"220 local\r\n").unwrap();
        exchange(&mut peer, "USER anonymous", "230 ready\r\n");
        let mut data = data_channel(&mut peer, "TYPE I", "RETR remote-narrow");
        data.write_all(b"mixed-\0-encoding").unwrap();
        drop(data);
        peer.get_mut().write_all(b"226 complete\r\n").unwrap();
        let mut data = data_channel(&mut peer, "TYPE I", "STOR returned");
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"mixed-\0-encoding");
        peer.get_mut().write_all(b"226 complete\r\n").unwrap();
    });
    unsafe {
        let root = InternetOpenA(null(), 1, null(), null(), 0);
        let ftp = InternetConnectW(
            root,
            wide_z("localhost").as_ptr(),
            port,
            null(),
            null(),
            1,
            0x0800_0000,
            17,
        );
        assert_ne!(ftp, 0);
        let remote = b"remote-narrow\0".as_ptr();
        let output = b"returned\0".as_ptr();
        assert_eq!(inet::FtpPutFileEx(ftp, name.as_ptr(), output, 2, 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert_eq!(
            inet::FtpGetFileEx(ftp, remote, name.as_ptr(), TRUE, 0x80, 2, 0),
            TRUE
        );
        assert_eq!(std::fs::read(&stored).unwrap(), b"mixed-\0-encoding");
        assert_eq!(
            inet::FtpGetFileEx(ftp, remote, name.as_ptr(), TRUE, 0x80, 2, 0),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_EXISTS);
        assert_eq!(inet::FtpPutFileEx(ftp, name.as_ptr(), output, 2, 0), TRUE);
        assert_eq!(InternetCloseHandle(root), TRUE);
    }
    server.join().unwrap();
    std::fs::remove_file(stored).unwrap();
    std::fs::remove_dir(temp).unwrap();
}
