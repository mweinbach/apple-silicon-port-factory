//! In-process MS_WINHELP viewer transport. Only an already running guest
//! viewer can receive these packets. Nothing launches an external viewer.
//! Wire format adapted from Wine 12 dlls/user32/winhelp.c, LGPL-2.1-or-later,
//! Copyright 1996 Martin von Loewis and 2002 Eric Pouech.

use super::*;

const HELP_QUIT: u32 = 2;
const HEADER: usize = 16;
const MAX_PACKET: usize = u16::MAX as usize;

#[repr(C)]
struct CopyData {
    tag: usize,
    size: u32,
    padding: u32,
    bytes: *const u8,
}
const _: () = assert!(std::mem::size_of::<CopyData>() == 24);

unsafe fn capture_text(ptr: usize, wide: bool) -> Result<Vec<u8>, u32> {
    if ptr == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = if wide {
        let units = guest::wide_units(ptr as *const u16, MAX_PACKET).ok_or(e::NOACCESS)?;
        crate::kernel32::string::wide_to_mb(0, 0, &units, None)?.0
    } else {
        guest::ansi_bytes(ptr as *const u8, MAX_PACKET).ok_or(e::NOACCESS)?
    };
    bytes.push(0);
    Ok(bytes)
}

unsafe fn packet(file: usize, command: u32, data: usize, wide: bool) -> Result<Vec<u8>, u32> {
    let extra = match command {
        // HELP_CONTEXT, QUIT, CONTENTS, HELPONHELP, SETCONTENTS,
        // CONTEXTPOPUP, FORCEFILE, FINDER and SETPOPUP_POS.
        1..=5 | 8 | 9 | 11 | 13 => Vec::new(),
        0x101 | 0x102 | 0x105 => capture_text(data, wide)?,
        // MULTIKEYHELP and HELPWININFO begin with the total byte count.
        // Their trailing variable-width strings must fit in the declared size.
        0x201 | 0x203 => {
            if !guest::valid(data, 4, false) {
                return Err(e::NOACCESS);
            }
            let size = (data as *const u32).read_unaligned() as usize;
            let prefix = if command == 0x201 { 4 } else { 24 };
            let width = if wide { 2 } else { 1 };
            let text_offset = prefix + if command == 0x201 { width } else { 0 };
            if !(text_offset + width..=MAX_PACKET - HEADER).contains(&size) {
                return Err(e::INVALID_PARAMETER);
            }
            if !guest::valid(data, size, false) {
                return Err(e::NOACCESS);
            }
            let src = std::slice::from_raw_parts(data as *const u8, size);
            if !src[text_offset..]
                .chunks_exact(width)
                .any(|chunk| chunk.iter().all(|&b| b == 0))
            {
                return Err(e::INVALID_PARAMETER);
            }
            if wide {
                let mut out = src[..prefix].to_vec();
                if command == 0x201 {
                    let key = (data as *const u8).add(4).cast::<u16>().read_unaligned();
                    let encoded = crate::kernel32::string::wide_to_mb(0, 0, &[key], None)?.0;
                    if encoded.len() != 1 {
                        return Err(e::INVALID_DATA);
                    }
                    out.push(encoded[0]);
                }
                let mut units = src[text_offset..]
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .take_while(|&v| v != 0)
                    .collect::<Vec<_>>();
                units.push(0);
                out.extend(crate::kernel32::string::wide_to_mb(0, 0, &units, None)?.0);
                let len = out.len() as u32;
                out[..4].copy_from_slice(&len.to_le_bytes());
                out
            } else {
                src.to_vec()
            }
        }
        _ => return Err(e::INVALID_PARAMETER),
    };
    let name = capture_text(file, wide)?;
    let size = HEADER + name.len() + extra.len();
    if size > MAX_PACKET {
        return Err(e::INSUFFICIENT_BUFFER);
    }
    let mut bytes = Vec::with_capacity(size);
    bytes.extend((size as u16).to_le_bytes());
    bytes.extend((command as u16).to_le_bytes());
    bytes.extend((data as u32).to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    let name_offset = if name.is_empty() { 0 } else { HEADER as u16 };
    let data_offset = if extra.is_empty() {
        0
    } else {
        (HEADER + name.len()) as u16
    };
    bytes.extend(name_offset.to_le_bytes());
    bytes.extend(data_offset.to_le_bytes());
    bytes.extend(name);
    bytes.extend(extra);
    Ok(bytes)
}

unsafe fn help(hwnd: HWND, file: usize, command: u32, data: usize, wide: bool) -> BOOL {
    let viewer = window::FindWindowA(b"MS_WINHELP\0".as_ptr(), std::ptr::null());
    let Some(target) = window::get(viewer as usize) else {
        if command == HELP_QUIT {
            return TRUE;
        }
        set_error(err::ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let bytes = match packet(file, command, data, wide) {
        Ok(bytes) => bytes,
        Err(error) => {
            set_error(error);
            return FALSE;
        }
    };
    // Retain the packet on the receiving thread even in case of an early
    // ReplyMessage, re-entrant sends, or termination of a waiting sender.
    let sender = hwnd as usize;
    let recipient = target.hwnd;
    message::OwnerSignal::call(target.tid, INFINITE, move || {
        let data = CopyData {
            tag: 0x0a1d_e505,
            size: bytes.len() as u32,
            padding: 0,
            bytes: bytes.as_ptr(),
        };
        message::SendMessageA(
            recipient as HWND,
            0x004a,
            sender,
            &data as *const _ as LPARAM,
        ) as BOOL
    })
    .unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        FALSE
    })
}

pub unsafe extern "win64" fn WinHelpA(hwnd: HWND, file: LPCSTR, command: u32, data: usize) -> BOOL {
    help(hwnd, file as usize, command, data, false)
}

pub unsafe extern "win64" fn WinHelpW(
    hwnd: HWND,
    file: LPCWSTR,
    command: u32,
    data: usize,
) -> BOOL {
    help(hwnd, file as usize, command, data, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_packet_is_bounded_and_holds_guest_owned_strings() {
        unsafe {
            let mut arg = [0xabu8; 9];
            arg[1..9].copy_from_slice(&[b'a', 0, b'b', 0, b'c', 0, 0, 0]);
            let data = arg.as_ptr().add(1) as usize;
            let name = [b'x' as u16, 0];
            let bytes = packet(name.as_ptr() as usize, 0x101, data, true).unwrap();
            assert_eq!(&bytes[..4], &[22, 0, 1, 1]);
            assert_eq!(&bytes[8..16], &[0, 0, 0, 0, 16, 0, 18, 0]);
            assert_eq!(&bytes[16..], b"x\0abc\0");
            assert_eq!(arg[0], 0xab);
            assert_eq!(packet(0, 0x203, 1, false), Err(e::NOACCESS));
            assert_eq!(packet(0, 0x201, data, true), Err(e::INVALID_PARAMETER));
            assert_eq!(packet(0, u32::MAX, 0, false), Err(e::INVALID_PARAMETER));
            let mut text = vec![b'a'; 32768];
            text.push(0);
            let start = text.as_ptr() as usize;
            assert_eq!(
                packet(start, 0x102, start, false),
                Err(e::INSUFFICIENT_BUFFER)
            );
        }
    }
}
