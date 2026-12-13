//! IPersistStream over a MIME header block. Keep caller stream callbacks
//! outside the body mutex. A save can reenter the table and edit a row.

use super::*;
use crate::com::com_call_slot_raw;

pub(in super::super) const STG_E_READFAULT: HRESULT = 0x8003001eu32 as HRESULT;
const STG_E_WRITEFAULT: HRESULT = 0x8003001du32 as HRESULT;
pub(in super::super) const STG_E_REVERTED: HRESULT = 0x80030102u32 as HRESULT;

pub(in super::super) unsafe fn call(stream: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
    if stream.is_null() || inaccessible(stream as usize, 8, false).is_some() {
        return E_INVALIDARG;
    }
    let table = stream.cast::<*const usize>().read_unaligned();
    if table.is_null() || inaccessible(table as usize, (slot + 1) * 8, false).is_some() {
        return E_INVALIDARG;
    }
    com_call_slot_raw(stream, slot, args).map_or(E_NOINTERFACE, |value| value as HRESULT)
}

pub(in super::super) unsafe fn seek(
    stream: LPVOID,
    relative: i64,
    origin: DWORD,
) -> Result<u64, HRESULT> {
    let mut offset = 0u64;
    let hr = call(
        stream,
        5,
        &[
            relative as u64,
            origin as u64,
            ptr::addr_of_mut!(offset) as u64,
        ],
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(offset)
    }
}

// A non-seekable stream must not lose a single byte of the following body.
// On seekable streams use larger reads and rewind any trailing data.
pub(in super::super) unsafe fn read_headers(stream: LPVOID) -> Result<(Rows, usize), HRESULT> {
    let position = seek(stream, 0, 1);
    let mut chunk = [0u8; 4096];
    let count = if position.is_ok() { chunk.len() } else { 1 };
    let mut bytes = Vec::new();
    loop {
        let mut fetched = 0u32;
        let hr = call(
            stream,
            3,
            &[
                chunk.as_mut_ptr() as u64,
                count as u64,
                ptr::addr_of_mut!(fetched) as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        let n = fetched as usize;
        if n > count {
            return Err(STG_E_READFAULT);
        }
        for (i, byte) in chunk[..n].iter().enumerate() {
            if bytes.len() == strings::DEFAULT_MAX_STR_LEN {
                log::warn!("inetcomm header block exceeds the bounded string reader limit");
                return Err(MIME_E_BUFFER_TOO_SMALL);
            }
            bytes.push(*byte);
            if bytes == b"\r\n" || bytes.ends_with(b"\r\n\r\n") {
                if i + 1 != n {
                    seek(stream, -((n - i - 1) as i64), 1)?;
                }
                let size = bytes.len();
                return Ok((parse(position.unwrap_or(0), &bytes[..size - 2])?, size));
            }
        }
        if n == 0 || hr == S_FALSE {
            return Ok((parse(position.unwrap_or(0), &bytes)?, bytes.len()));
        }
    }
}

pub(in super::super) fn parse(base: u64, bytes: &[u8]) -> Result<Rows, HRESULT> {
    let mut rows = Rows {
        base,
        ..Rows::default()
    };
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r\n").unwrap_or(line);
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            checked_value(line)?;
            let Some(Row {
                value: Value::Wire(previous),
                ..
            }) = rows.items.last_mut()
            else {
                return Err(MIME_E_INVALID_HEADER_NAME);
            };
            previous.extend_from_slice(b"\r\n");
            previous.extend_from_slice(line);
        } else {
            if rows.items.len() >= 4096 {
                return Err(MIME_E_BUFFER_TOO_SMALL);
            }
            let (name, space, data) = split_row(line)?;
            checked_value(data)?;
            rows.push(name, Value::Wire(data.to_vec()), space);
        }
    }
    Ok(rows)
}

pub(in super::super) fn serialized(state: &MimeBodyState) -> Result<Vec<u8>, HRESULT> {
    let mut bytes = Vec::new();
    for row in &state.props.items {
        let data = row.wire(state.charset, true)?;
        if bytes.len() + data.len() + 4 > ULONG::MAX as usize {
            return Err(E_OUTOFMEMORY);
        }
        bytes
            .try_reserve(data.len() + 4)
            .map_err(|_| E_OUTOFMEMORY)?;
        bytes.extend_from_slice(&data);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"\r\n");
    Ok(bytes)
}

pub(super) unsafe extern "win64" fn load(this: Object, stream: LPVOID) -> HRESULT {
    if this.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    let revision = (*this).inner.state().props.revision;
    let mut rows = match read_headers(stream) {
        Ok((rows, _)) => rows,
        Err(hr) => return hr,
    };
    let mut state = (*this).inner.state();
    if let Err(hr) = state.membership.check_write() {
        return hr;
    }
    if state.props.revision != revision {
        return STG_E_REVERTED;
    }
    rows.revision = revision.wrapping_add(1);
    state.props = rows;
    state.dirty = false;
    S_OK
}

pub(super) unsafe extern "win64" fn save(this: Object, stream: LPVOID, clear: BOOL) -> HRESULT {
    if this.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    let (bytes, revision) = {
        let state = (*this).inner.state();
        match serialized(&state) {
            Ok(bytes) => (bytes, state.props.revision),
            Err(hr) => return hr,
        }
    };
    let hr = write(stream, &bytes);
    if hr < 0 {
        return hr;
    }
    if clear != 0 {
        let mut state = (*this).inner.state();
        if state.props.revision == revision {
            state.dirty = false;
        }
    }
    S_OK
}

pub(in super::super) unsafe fn write(stream: LPVOID, bytes: &[u8]) -> HRESULT {
    if bytes.len() > ULONG::MAX as usize {
        return E_OUTOFMEMORY;
    }
    let mut count = 0u32;
    let hr = call(
        stream,
        4,
        &[
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            ptr::addr_of_mut!(count) as u64,
        ],
    );
    if hr < 0 {
        return hr;
    }
    if count as usize != bytes.len() {
        return STG_E_WRITEFAULT;
    }
    S_OK
}

pub(super) unsafe extern "win64" fn size(this: Object, out: *mut u64) -> HRESULT {
    if this.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    match serialized(&(*this).inner.state()) {
        Ok(data) => {
            out.write_unaligned(data.len() as u64);
            S_OK
        }
        Err(hr) => hr,
    }
}
