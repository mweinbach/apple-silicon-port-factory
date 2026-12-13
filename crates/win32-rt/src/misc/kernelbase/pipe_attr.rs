//! KernelBase named-pipe attribute queries.
//!
//! Prototype and `PIPE_ATTRIBUTE_TYPE` enum follow Windows `winbasep.h`
//! (`PipeAttribute = 0`, `PipeConnectionAttribute = 1`, `PipeHandleAttribute = 2`)
//! and the standard NPFS attributes exposed by `GetNamedPipeServerProcessId`,
//! `GetNamedPipeServerSessionId`, `GetNamedPipeClientProcessId`,
//! `GetNamedPipeClientSessionId`, and `GetNamedPipeClientComputerNameW`.

use crate::kernel32::{file, guest};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCSTR, TRUE};
use std::ptr::null_mut;

const PIPE_ATTRIBUTE: u32 = 0;
const PIPE_CONNECTION_ATTRIBUTE: u32 = 1;
const PIPE_HANDLE_ATTRIBUTE: u32 = 2;

unsafe fn query_u32_attr(
    f: unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL,
    pipe: HANDLE,
) -> Result<Vec<u8>, u32> {
    let mut value = 0u32;
    if f(pipe, &mut value) == FALSE {
        return Err(crate::teb::last_error());
    }
    Ok(value.to_le_bytes().to_vec())
}

unsafe fn query_client_computer_name(pipe: HANDLE) -> Result<Vec<u8>, u32> {
    let mut wide = [0u16; 256];
    if file::GetNamedPipeClientComputerNameW(pipe, wide.as_mut_ptr(), wide.len() as u32) == FALSE {
        return Err(crate::teb::last_error());
    }
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let mut bytes = Vec::with_capacity((len + 1) * 2);
    for &unit in &wide[..len] {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    Ok(bytes)
}

pub unsafe extern "win64" fn GetNamedPipeAttribute(
    pipe: HANDLE,
    attribute_type: u32,
    attribute_name: LPCSTR,
    attribute_value: *mut u8,
    attribute_value_length: *mut usize,
) -> BOOL {
    if attribute_type > PIPE_HANDLE_ATTRIBUTE
        || attribute_name.is_null()
        || attribute_value_length.is_null()
    {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let cap = match guest::read::<8>(attribute_value_length.cast()) {
        Ok(bytes) => usize::from_le_bytes(bytes),
        Err(code) => return guest::fail(code),
    };
    if !guest::writable(attribute_value_length, 8) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    if cap > 0 && attribute_value.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if cap > 0 && !guest::writable(attribute_value, cap) {
        return guest::fail(err::ERROR_NOACCESS);
    }

    let name = match guest::ansi(attribute_name, 256) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return guest::fail(err::ERROR_INVALID_PARAMETER),
        Err(code) => return guest::fail(code),
    };

    let payload = match (attribute_type, name.as_slice()) {
        (PIPE_ATTRIBUTE, b"ServerProcessId") => {
            query_u32_attr(file::GetNamedPipeServerProcessId, pipe)
        }
        (PIPE_ATTRIBUTE, b"ServerSessionId") => {
            query_u32_attr(file::GetNamedPipeServerSessionId, pipe)
        }
        (PIPE_CONNECTION_ATTRIBUTE, b"ClientProcessId") => {
            query_u32_attr(file::GetNamedPipeClientProcessId, pipe)
        }
        (PIPE_CONNECTION_ATTRIBUTE, b"ClientSessionId") => {
            query_u32_attr(file::GetNamedPipeClientSessionId, pipe)
        }
        (PIPE_CONNECTION_ATTRIBUTE, b"ClientComputerName") => query_client_computer_name(pipe),
        _ => {
            if file::GetNamedPipeHandleStateW(
                pipe,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                0,
            ) == FALSE
            {
                return FALSE;
            }
            return guest::fail(err::ERROR_NOT_FOUND);
        }
    };

    let data = match payload {
        Ok(bytes) => bytes,
        Err(code) => return guest::fail(code),
    };

    if let Err(code) = guest::write(attribute_value_length, &data.len().to_le_bytes()) {
        return guest::fail(code);
    }
    if cap < data.len() {
        return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !data.is_empty() {
        if let Err(code) = guest::write(attribute_value, &data) {
            return guest::fail(code);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::strings::to_wide_z;
    use crate::types::INVALID_HANDLE_VALUE;
    use crate::{handles, teb};

    #[test]
    fn named_pipe_attribute_queries_server_and_client_metadata_and_sizes() {
        let name = format!(
            r"\\.\pipe\port-pipe-attr-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let wide = to_wide_z(&name);

        unsafe {
            let server = file::CreateNamedPipeW(
                wide.as_ptr(),
                3, // PIPE_ACCESS_DUPLEX
                0, // PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT
                1,
                4096,
                4096,
                0,
                null_mut(),
            );
            assert_ne!(server, INVALID_HANDLE_VALUE);

            let client = file::CreateFileW(
                wide.as_ptr(),
                0xc000_0000, // GENERIC_READ | GENERIC_WRITE
                0,
                null_mut(),
                3, // OPEN_EXISTING
                0,
                null_mut(),
            );
            assert_ne!(client, INVALID_HANDLE_VALUE);
            let connected = file::ConnectNamedPipe(server, null_mut());
            assert!(connected != FALSE || teb::last_error() == 535); // ERROR_PIPE_CONNECTED

            let mut val_box = [0xabu8; 10];
            let mut len_box = [0xcdu8; 10];
            let val = val_box.as_mut_ptr().add(1);
            let len = len_box.as_mut_ptr().add(1).cast::<usize>();

            // Buffer too small reports required size (4 bytes).
            len.write_unaligned(2);
            assert_eq!(
                GetNamedPipeAttribute(server, PIPE_ATTRIBUTE, b"ServerProcessId\0".as_ptr(), val, len),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(len.read_unaligned(), 4);

            // ServerProcessId and ClientProcessId both match our guest PID.
            let expected_pid = GetCurrentProcessId();
            len.write_unaligned(4);
            assert_eq!(
                GetNamedPipeAttribute(server, PIPE_ATTRIBUTE, b"ServerProcessId\0".as_ptr(), val, len),
                TRUE
            );
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!(val.cast::<u32>().read_unaligned(), expected_pid);

            len.write_unaligned(4);
            assert_eq!(
                GetNamedPipeAttribute(
                    server,
                    PIPE_CONNECTION_ATTRIBUTE,
                    b"ClientProcessId\0".as_ptr(),
                    val,
                    len,
                ),
                TRUE
            );
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!(val.cast::<u32>().read_unaligned(), expected_pid);
            assert_eq!((val_box[0], len_box[0], len_box[9]), (0xab, 0xcd, 0xcd));

            // ClientComputerName returns NUL-terminated UTF-16 bytes.
            let mut comp_buf = [0u8; 512];
            let mut comp_len = comp_buf.len();
            assert_eq!(
                GetNamedPipeAttribute(
                    server,
                    PIPE_CONNECTION_ATTRIBUTE,
                    b"ClientComputerName\0".as_ptr(),
                    comp_buf.as_mut_ptr(),
                    &mut comp_len,
                ),
                TRUE
            );
            assert!(comp_len >= 4 && comp_len % 2 == 0);
            assert_eq!(&comp_buf[comp_len - 2..comp_len], &[0, 0]);

            // Unknown attribute returns ERROR_NOT_FOUND; invalid type returns ERROR_INVALID_PARAMETER.
            let mut dummy_len = 4usize;
            assert_eq!(
                GetNamedPipeAttribute(
                    server,
                    PIPE_HANDLE_ATTRIBUTE,
                    b"NoSuchAttr\0".as_ptr(),
                    val,
                    &mut dummy_len,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            assert_eq!(
                GetNamedPipeAttribute(server, 9, b"ServerProcessId\0".as_ptr(), val, &mut dummy_len),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                GetNamedPipeAttribute(
                    null_mut(),
                    PIPE_ATTRIBUTE,
                    b"ServerProcessId\0".as_ptr(),
                    val,
                    &mut dummy_len,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            assert!(handles::close(client));
            assert!(handles::close(server));
        }
    }
}
