use super::*;
use std::ptr::{null, null_mut};

fn client_frame(stream: &mut TcpStream, first: u8, expected: &[u8]) {
    let mut header = [0; 6];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[0], first);
    assert_eq!(header[1], 128 | expected.len() as u8);
    let mut bytes = vec![0; expected.len()];
    stream.read_exact(&mut bytes).unwrap();
    for (i, b) in bytes.iter_mut().enumerate() {
        *b ^= header[2 + i % 4];
    }
    assert_eq!(bytes, expected);
}

#[test]
fn upgrade_keeps_read_ahead_masks_frames_and_survives_parent_close() {
    let _guard = OFFLINE_ENV_LOCK.read().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        let (line, headers, body) = read_http_request(&mut peer);
        assert_eq!(line, "GET /ws HTTP/1.1");
        assert!(body.is_empty());
        assert_eq!(find_header(&headers, "Upgrade"), Some("websocket"));
        let key = find_header(&headers, "Sec-WebSocket-Key").unwrap();
        assert_eq!(key.len(), 24);
        let accept = crate::misc::websocket::compute_ws_accept(key);
        let mut packet = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").into_bytes();
        packet.extend_from_slice(b"\x81\x03abc\x89\x01p\x82\x00");
        peer.write_all(&packet).unwrap();
        client_frame(&mut peer, 0x8a, b"p");
        client_frame(&mut peer, 0x02, b"xy");
        client_frame(&mut peer, 0x80, b"z");
        client_frame(&mut peer, 0x88, b"\x03\xe8bye");
        peer.write_all(b"\x88\x05\x03\xe9end").unwrap();
    });
    unsafe {
        let session = WinHttpOpen(null(), 1, null(), null(), 0);
        let conn = WinHttpConnect(session, wide_z("127.0.0.1").as_ptr(), port, 0);
        let request = WinHttpOpenRequest(
            conn,
            null(),
            wide_z("/ws").as_ptr(),
            null(),
            null(),
            null(),
            0,
        );
        assert_eq!(WinHttpSetOption(request, 114, null(), 0), TRUE);
        assert_eq!(WinHttpWebSocketCompleteUpgrade(request, 0), 0);
        assert_eq!(crate::teb::last_error(), 12019);
        assert_eq!(
            WinHttpSendRequest(request, null(), 0, null(), 0, 0, 0),
            TRUE
        );
        assert_eq!(query_header_wide(request, 0x8000_0040, None), "websocket");
        assert_eq!(WinHttpReceiveResponse(request, null_mut()), TRUE);
        assert_eq!(
            query_header_wide(request, WINHTTP_QUERY_STATUS_CODE, None),
            "101"
        );
        let sock = WinHttpWebSocketCompleteUpgrade(request, 0x1_0000_0001);
        assert_ne!(sock, 0);
        assert_eq!(WinHttpWebSocketCompleteUpgrade(request, 0), 0);
        for handle in [request, conn, session] {
            assert_eq!(WinHttpCloseHandle(handle), TRUE);
        }
        let mut ctx = [0; 9];
        let mut size = 8;
        assert_eq!(
            WinHttpQueryOption(sock, 45, ctx.as_mut_ptr().add(1), &mut size),
            TRUE
        );
        assert_eq!(ctx.as_slice(), &[0, 1, 0, 0, 0, 1, 0, 0, 0]);
        let (mut count, mut kind, mut status) = (999, 999, 999);
        let mut buf = [0xca; 4];
        assert_eq!(
            WinHttpWebSocketQueryCloseStatus(sock, &mut status, null_mut(), 0, &mut count),
            4317
        );
        assert_eq!((status, count), (999, 999));
        for (ty, bytes) in [(3, &b"ab"[..]), (2, b"c"), (0, b"")] {
            assert_eq!(
                WinHttpWebSocketReceive(sock, buf.as_mut_ptr(), 2, &mut count, &mut kind),
                0
            );
            assert_eq!(kind, ty);
            assert_eq!(&buf[..count as usize], bytes);
        }
        assert_eq!(WinHttpWebSocketSend(sock, 1, b"xy".as_ptr(), 2), 0);
        assert_eq!(WinHttpWebSocketSend(sock, 0, b"z".as_ptr(), 1), 0);
        assert_eq!(WinHttpWebSocketShutdown(sock, 1000, b"bye".as_ptr(), 3), 0);
        assert_eq!(WinHttpWebSocketSend(sock, 0, null(), 0), 4317);
        assert_eq!(WinHttpWebSocketClose(sock, 1000, null(), 0), 0);
        buf.fill(0xca);
        assert_eq!(
            WinHttpWebSocketQueryCloseStatus(sock, &mut status, buf.as_mut_ptr(), 2, &mut count),
            122
        );
        assert_eq!((status, count, buf), (1001, 3, [0xca; 4]));
        assert_eq!(
            WinHttpWebSocketQueryCloseStatus(sock, &mut status, buf.as_mut_ptr(), 4, &mut count),
            0
        );
        assert_eq!(&buf, b"end\xca");
        assert_eq!(WinHttpCloseHandle(sock), TRUE);
        assert_eq!(WinHttpWebSocketSend(sock, 0, null(), 0), 6);
    }
    server.join().unwrap();
}
