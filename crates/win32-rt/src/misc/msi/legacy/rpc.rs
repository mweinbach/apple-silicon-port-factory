// SPDX-License-Identifier: LGPL-2.1-or-later
//! Local IWineMsiRemote v0.0, Wine 12.0-rc2 dlls/msi/winemsi.idl and
//! dlls/msi/custom.c (Mike McCormack, CodeWeavers). The Wire API uses
//! NDR32 even though the native RPC_MESSAGE and interface are Win64.

use super::*;

const GET_ACTION_INFO: u32 = 33;
const CLOSE_HANDLE: u32 = 34;
const RPC_X_BAD_STUB_DATA: u32 = 1783;
const LOCAL_NDR: u32 = 0x10;
const VALID_PROC: u32 = 0x8000;
const MAX_UNITS: usize = 32_768;

#[repr(C)]
#[derive(Default)]
struct Message {
    handle: usize,
    representation: u32,
    buffer: usize,
    length: u32,
    proc_num: u32,
    syntax: usize,
    interface: usize,
    token: usize,
    epv: usize,
    context: usize,
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<Message>() == 80);

struct Buffer(usize);
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { rpcrt4::I_RpcFreeBuffer(self.0) };
    }
}

unsafe fn exchange(binding: usize, procedure: u32, data: &[u8]) -> Result<Vec<u8>, u32> {
    let mut interface = [0u8; 96];
    interface[..4].copy_from_slice(&96u32.to_le_bytes());
    interface[4..20].copy_from_slice(&guid("56d58b64-8780-4c22-a8bc-8b0b29e4a9f8").to_bytes());
    interface[24..40].copy_from_slice(&guid("8a885d04-1ceb-11c9-9fe8-08002b104860").to_bytes());
    interface[40..44].copy_from_slice(&2u32.to_le_bytes());
    let mut message = Message {
        handle: binding,
        representation: LOCAL_NDR,
        length: data.len() as u32,
        proc_num: VALID_PROC | procedure,
        interface: interface.as_ptr() as usize,
        ..Message::default()
    };
    // rpcrt4 associates allocations with the address of the original
    // message. Keep it fixed until the buffer has been released.
    let ptr = std::ptr::addr_of_mut!(message) as usize;
    let rc = rpcrt4::I_RpcGetBuffer(ptr);
    if rc != 0 {
        return Err(rc as u32);
    }
    let _buffer = Buffer(ptr);
    if message.buffer == 0 || (message.length as usize) < data.len() {
        return Err(RPC_X_BAD_STUB_DATA);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), message.buffer as *mut u8, data.len());
    let rc = rpcrt4::I_RpcSendReceive(ptr);
    if rc != 0 {
        return Err(rc as u32);
    }
    let bytes = message.length as usize;
    if message.representation != LOCAL_NDR
        || !(4..=5 * MAX_UNITS + 64).contains(&bytes)
        || message.buffer == 0
        || memory::inaccessible(message.buffer, bytes, false).is_some()
    {
        return Err(RPC_X_BAD_STUB_DATA);
    }
    Ok(std::slice::from_raw_parts(message.buffer as *const u8, bytes).to_vec())
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], u32> {
        let data = self.0.get(..count).ok_or(RPC_X_BAD_STUB_DATA)?;
        self.0 = &self.0[count..];
        Ok(data)
    }

    fn dword(&mut self) -> Result<u32, u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    // Each top-level [out, string] pointer is followed immediately by
    // its conformant varying string, then DWORD padding on the wire.
    fn string(&mut self, wide: bool) -> Result<Option<String>, u32> {
        if self.dword()? == 0 {
            return Ok(None);
        }
        let capacity = self.dword()? as usize;
        let offset = self.dword()?;
        let count = self.dword()? as usize;
        if offset != 0 || count == 0 || count > capacity || capacity > MAX_UNITS {
            return Err(RPC_X_BAD_STUB_DATA);
        }
        let bytes = self.take(count * if wide { 2 } else { 1 })?;
        self.take((4 - bytes.len() % 4) % 4)?;
        let text = if wide {
            let mut units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            if units.pop() != Some(0) {
                return Err(RPC_X_BAD_STUB_DATA);
            }
            String::from_utf16(&units).map_err(|_| RPC_X_BAD_STUB_DATA)?
        } else {
            let value = bytes.strip_suffix(&[0]).ok_or(RPC_X_BAD_STUB_DATA)?;
            std::str::from_utf8(value)
                .map_err(|_| RPC_X_BAD_STUB_DATA)?
                .to_owned()
        };
        if text.contains('\0') {
            return Err(RPC_X_BAD_STUB_DATA);
        }
        Ok(Some(text))
    }
}

pub(super) struct Action {
    pub name: String,
    pub kind: u32,
    pub dll: String,
    pub procedure: String,
    pub package: MSIHANDLE,
}

fn decode(data: &[u8]) -> Result<Action, u32> {
    let mut reader = Reader(data);
    let name = reader.string(true)?;
    let kind = reader.dword()?;
    let dll = reader.string(true)?;
    let procedure = reader.string(false)?;
    let package = reader.dword()?;
    let status = reader.dword()?;
    if !reader.0.is_empty() {
        return Err(RPC_X_BAD_STUB_DATA);
    }
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    if package == 0 {
        return Err(ERROR_INVALID_HANDLE);
    }
    // Retain the remote handle even if the action fields are absent.
    // The local execution gate rejects them and CloseHandle still runs.
    Ok(Action {
        name: name.unwrap_or_default(),
        kind,
        dll: dll.unwrap_or_default(),
        procedure: procedure.unwrap_or_default(),
        package,
    })
}

pub(super) unsafe fn invoke(binding: usize, pid: u32, id: [u8; 16]) -> u32 {
    let rc = rpcrt4::RpcMgmtIsServerListening(binding);
    if rc != 0 {
        return rc as u32;
    }
    // The transport checks the interface UUID, version and operation,
    // then dispatches only to the current process's guest RPC server.
    let info = match exchange(binding, GET_ACTION_INFO, &id).and_then(|data| decode(&data)) {
        Err(code) => return code,
        Ok(info) => info,
    };
    let status = action::execute(pid, &info);
    let closed = match exchange(binding, CLOSE_HANDLE, &info.package.to_le_bytes()) {
        Ok(bytes) if bytes.len() == 4 => u32::from_le_bytes(bytes.try_into().unwrap()),
        Ok(_) => RPC_X_BAD_STUB_DATA,
        Err(code) => code,
    };
    if status == ERROR_SUCCESS {
        closed
    } else {
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(bytes: &mut Vec<u8>, text: &str, wide: bool) {
        let units = if wide {
            text.encode_utf16().count()
        } else {
            text.len()
        } as u32
            + 1;
        for n in [0x20008, units, 0, units] {
            bytes.extend(n.to_le_bytes());
        }
        if wide {
            bytes.extend(to_wide_z(text).into_iter().flat_map(u16::to_le_bytes));
        } else {
            bytes.extend(text.as_bytes());
            bytes.push(0);
        }
        while bytes.len() % 4 != 0 {
            bytes.push(0xcd);
        }
    }

    #[test]
    fn ndr_action_requires_complete_aligned_strings_and_preserves_status() {
        let mut data = Vec::new();
        string(&mut data, "Action", true);
        data.extend(17u32.to_le_bytes());
        string(&mut data, r"C:\Test\π.dll", true);
        string(&mut data, "RunNow", false);
        data.extend(0x0000_9123u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        let info = decode(&data).unwrap();
        assert_eq!(info.name, "Action");
        assert_eq!(info.kind, 17);
        assert_eq!(info.dll, r"C:\Test\π.dll");
        assert_eq!(info.procedure, "RunNow");
        assert_eq!(info.package, 0x9123);
        for limit in 0..data.len() {
            assert_eq!(decode(&data[..limit]).err(), Some(RPC_X_BAD_STUB_DATA));
        }
        for i in [4, 8, 12, 28] {
            let mut bad = data.clone();
            bad[i] = 0xff;
            if i == 4 {
                bad[7] = 1;
            }
            assert_eq!(decode(&bad).err(), Some(RPC_X_BAD_STUB_DATA));
        }
        data.push(0);
        assert_eq!(decode(&data).err(), Some(RPC_X_BAD_STUB_DATA));
        let mut unknown = [0; 24];
        unknown[20] = 13;
        assert_eq!(decode(&unknown).err(), Some(ERROR_INVALID_DATA));
    }
}
