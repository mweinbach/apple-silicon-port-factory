//! IMFASFIndexer, wmcontainer.h. Read existing indexes from the suffix
//! byte stream or generate a new one from IMFASFMultiplexer packets.
//! https://learn.microsoft.com/windows/win32/medfound/using-the-indexer-to-write-a-new-index

use super::*;
use crate::com::ComPtr;
use crate::misc::mferror::MF_E_UNSUPPORTED_REPRESENTATION;
use crate::misc::mfplat::byte_stream::Reader;
use std::ptr::addr_of_mut;
use temporal::{Encoded, Index, Layout};

const WRITE: u32 = 1;
const REVERSE: u32 = 2;
const NOT_COMMITTED: HRESULT = 0xc00d_4655u32 as HRESULT;
const ALREADY_INITIALIZED: HRESULT = 0xc00d_4650u32 as HRESULT;
const DESCRIPTOR: usize = 92; // sizeof(ASF_INDEX_DESCRIPTOR), Win64
type Hr<T> = Result<T, HRESULT>;

#[derive(Default)]
pub(super) struct State {
    flags: u32,
    index: Option<Index>,
    stream: Option<ComPtr>,
    completed: Option<Arc<Encoded>>,
}

impl State {
    fn writing(&mut self) -> Hr<&mut Index> {
        let index = self.index.as_mut().ok_or(MF_E_NOT_INITIALIZED)?;
        if self.flags != WRITE || self.completed.is_some() {
            return Err(MF_E_INVALIDREQUEST);
        }
        Ok(index)
    }

    fn reading(&mut self) -> Hr<&mut Index> {
        let index = self.index.as_mut().ok_or(MF_E_NOT_INITIALIZED)?;
        if self.flags == WRITE {
            return Err(MF_E_INVALIDREQUEST);
        }
        Ok(index)
    }
}

impl AsfIndexerObj {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

unsafe fn layout(info: *mut c_void) -> Hr<Layout> {
    if info.is_null() {
        return Err(E_INVALIDARG);
    }
    let bytes = if let Some(object) = framing::native_info(info) {
        serialize_content_info_header(object)?
    } else {
        // Foreign COM implementations supply the same serialized header.
        let mut size = 0u32;
        check_hr(com_call_slot(info, 5, 0, addr_of_mut!(size) as u64, 0))?;
        if !(ASF_MIN_HEADER_SIZE..=header_input::MAX_SECTION).contains(&(size as usize)) {
            return Err(MF_E_ASF_INVALIDDATA);
        }
        let buffer = receive_com(|out| MFCreateMemoryBuffer(size, out))?;
        check_hr(com_call_slot(
            info,
            5,
            buffer.as_usize() as u64,
            addr_of_mut!(size) as u64,
            0,
        ))?;
        read_buffer_bytes(buffer.as_ptr())?
    };
    let header = parse_asf_header(&bytes)?;
    if header.header_size != bytes.len() as u64
        && header.header_size.checked_add(header::DATA_HEADER as u64) != Some(bytes.len() as u64)
    {
        return Err(MF_E_ASF_MISSINGDATA);
    }
    Layout::new(&header)
}

pub(super) unsafe extern "win64" fn idx_set_flags(this: usize, flags: u32) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if flags > 7 || flags & (WRITE | REVERSE) == (WRITE | REVERSE) {
        return E_INVALIDARG;
    }
    if flags & 4 != 0 {
        log::warn!("IMFASFIndexer cannot publish live indexes while writing");
        return MF_E_UNSUPPORTED_REPRESENTATION;
    }
    let mut state = obj.lock();
    if state.index.is_some() && (state.flags ^ flags) & WRITE != 0 {
        return MF_E_INVALIDREQUEST;
    }
    state.flags = flags;
    S_OK
}

pub(super) unsafe extern "win64" fn idx_get_flags(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    out.write_unaligned(obj.lock().flags);
    S_OK
}

pub(super) unsafe extern "win64" fn idx_initialize(this: usize, info: *mut c_void) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let data = match layout(info) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let mut state = obj.lock();
    if state.index.is_some() {
        return MF_E_INVALIDREQUEST;
    }
    state.index = Some(Index::new(data, state.flags == WRITE));
    S_OK
}

pub(super) unsafe extern "win64" fn idx_get_index_position(
    this: usize,
    info: *mut c_void,
    offset: *mut u64,
) -> HRESULT {
    if info.is_null() || offset.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if obj.lock().index.is_none() {
        return MF_E_NOT_INITIALIZED;
    }
    // Re-read the header. End and CommitIndex can change both the data
    // object size and the length of the header extension after Initialize.
    match layout(info) {
        Ok(data) => {
            offset.write_unaligned(data.offset);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn load_stream(stream: *mut c_void, data: Layout) -> Hr<(ComPtr, Index)> {
    let owner = ComPtr::retain(stream).ok_or(E_POINTER)?;
    let reader = Reader::open(stream)?;
    if reader.length > temporal::MAX_BYTES as u64 {
        log::warn!("IMFASFIndexer refuses an oversized index suffix");
        return Err(MF_E_UNSUPPORTED_REPRESENTATION);
    }
    let mut bytes = vec![0u8; reader.length as usize];
    reader.read(0, &mut bytes)?;
    Ok((owner, Index::parse(data, &bytes)?))
}

pub(super) unsafe extern "win64" fn idx_set_index_byte_streams(
    this: usize,
    streams: *const *mut c_void,
    n: u32,
) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if n != 0 && streams.is_null() {
        return E_POINTER;
    }
    // SetIndexByteStreams cannot replace backing streams after indexing
    // has begun. Reading takes one stream containing the complete suffix.
    if obj
        .lock()
        .index
        .as_ref()
        .is_some_and(|index| index.packets != 0)
    {
        return ALREADY_INITIALIZED;
    }
    if n > 1 {
        log::warn!("IMFASFIndexer uses one suffix stream for presentation-time indexes");
        return MF_E_UNSUPPORTED_REPRESENTATION;
    }
    let data = match obj.lock().reading() {
        Ok(index) => index.layout,
        Err(hr) => return hr,
    };
    let (stream, index) = if n == 0 {
        (None, Index::new(data, false))
    } else {
        match load_stream(streams.read_unaligned(), data) {
            Ok((owner, index)) => (Some(owner), index),
            Err(hr) => return hr,
        }
    };
    let old = {
        let mut state = obj.lock();
        state.index = Some(index);
        std::mem::replace(&mut state.stream, stream)
    };
    drop(old);
    S_OK
}

pub(super) unsafe extern "win64" fn idx_get_index_byte_stream_count(
    this: usize,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    count.write_unaligned(u32::from(obj.lock().stream.is_some()));
    S_OK
}

// ASF_INDEX_IDENTIFIER occupies 20 bytes on Win64 including trailing
// padding. Use explicit offsets for potentially odd-aligned descriptors.
unsafe fn identifier(ptr: *const u8) -> Hr<(Guid, u16)> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    Ok((
        ptr.cast::<Guid>().read_unaligned(),
        ptr.add(16).cast::<u16>().read_unaligned(),
    ))
}

pub(super) unsafe extern "win64" fn idx_get_index_status(
    this: usize,
    id: *const u8,
    indexed: *mut BOOL,
    desc: *mut u8,
    len: *mut u32,
) -> HRESULT {
    if indexed.is_null() || len.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let (kind, stream) = match identifier(id) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let interval = {
        let state = obj.lock();
        let Some(index) = &state.index else {
            return MF_E_NOT_INITIALIZED;
        };
        index.interval(stream).filter(|_| kind == Guid::ZERO)
    };
    let Some(interval) = interval else {
        indexed.write_unaligned(FALSE);
        len.write_unaligned(0);
        return S_OK;
    };
    let cap = len.read_unaligned();
    indexed.write_unaligned(TRUE);
    len.write_unaligned(DESCRIPTOR as u32);
    if desc.is_null() || cap < DESCRIPTOR as u32 {
        return MF_E_BUFFERTOOSMALL;
    }
    let mut bytes = [0u8; DESCRIPTOR];
    bytes[16..18].copy_from_slice(&stream.to_le_bytes());
    bytes[20..22].copy_from_slice(&4u16.to_le_bytes());
    bytes[88..].copy_from_slice(&interval.to_le_bytes());
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), desc, bytes.len());
    S_OK
}

pub(super) unsafe extern "win64" fn idx_set_index_status(
    this: usize,
    desc: *const u8,
    n: u32,
    enabled: BOOL,
) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    if desc.is_null() {
        return E_POINTER;
    }
    if n < DESCRIPTOR as u32 {
        return E_INVALIDARG;
    }
    let (kind, stream) = match identifier(desc) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let mut state = obj.lock();
    let index = match state.writing() {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let width = desc.add(20).cast::<u16>().read_unaligned();
    let interval = desc.add(88).cast::<u32>().read_unaligned();
    if kind != Guid::ZERO || enabled != FALSE && !matches!(width, 4 | u16::MAX) {
        log::warn!("IMFASFIndexer supports presentation time with DWORD offsets");
        return MF_E_UNSUPPORTED_REPRESENTATION;
    }
    index
        .configure(stream, enabled != FALSE, interval)
        .map_or_else(|hr| hr, |()| S_OK)
}

pub(super) unsafe extern "win64" fn idx_get_seek_position_for_value(
    this: usize,
    value: *const u8,
    id: *const u8,
    offset: *mut u64,
    time: *mut i64,
    payload: *mut u32,
) -> HRESULT {
    if value.is_null() || offset.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let (kind, stream) = match identifier(id) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    if kind != Guid::ZERO {
        return temporal::NO_INDEX;
    }
    if value.cast::<u16>().read_unaligned() != 20 {
        return E_INVALIDARG;
    } // VT_I8
    let target = value.add(8).cast::<i64>().read_unaligned();
    if target < 0 {
        return MF_E_ASF_OUTOFRANGE;
    }
    let point = {
        let state = obj.lock();
        let Some(index) = &state.index else {
            return MF_E_NOT_INITIALIZED;
        };
        match index.seek(stream, target as u64, state.flags == REVERSE) {
            Ok(point) => point,
            Err(hr) => return hr,
        }
    };
    offset.write_unaligned(point.offset);
    if !time.is_null() {
        time.write_unaligned(point.time as i64);
    }
    if !payload.is_null() {
        payload.write_unaligned(point.payload);
    }
    S_OK
}

unsafe fn append(obj: &AsfIndexerObj, sample: *mut c_void) -> Hr<()> {
    let (size, number) = {
        let mut state = obj.lock();
        let index = state.writing()?;
        (index.layout.size, index.packets)
    };
    let mut count = 0u32;
    let mut length = 0u32;
    check_hr(com_call_slot(sample, 39, addr_of_mut!(count) as u64, 0, 0))?;
    check_hr(com_call_slot(sample, 45, addr_of_mut!(length) as u64, 0, 0))?;
    if count != 1 || length != size {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    let bytes = read_sample_bytes(sample)?;
    let mut state = obj.lock();
    let index = state.writing()?;
    if index.packets != number {
        return Err(MF_E_NOTACCEPTING);
    }
    index.append(&bytes)
}

pub(super) unsafe extern "win64" fn idx_generate_index_entries(
    this: usize,
    sample: *mut c_void,
) -> HRESULT {
    if sample.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    append(obj, sample).map_or_else(|hr| hr, |()| S_OK)
}

unsafe fn commit(obj: &AsfIndexerObj, info: *mut c_void) -> Hr<()> {
    if info.is_null() {
        return Err(E_INVALIDARG);
    }
    let Some(content) = framing::native_info(info) else {
        log::warn!("IMFASFIndexer cannot attach Index Parameters to a foreign content object");
        return Err(MF_E_UNSUPPORTED_REPRESENTATION);
    };
    let mut state = obj.lock();
    let index = state.writing()?;
    // Both objects are runtime-owned. No foreign calls or releases while
    // publishing the paired index and its Header Extension parameters.
    let mut file = content.state.lock().unwrap_or_else(|e| e.into_inner());
    if file.file_id != index.layout.file_id
        || file.packet_size != index.layout.size
        || file.header_info.is_some()
        || file.parsing
    {
        return Err(MF_E_INVALIDREQUEST);
    }
    if file.stats.packets != 0 && file.stats.packets != index.packets {
        return Err(MF_E_INVALIDREQUEST);
    }
    let encoded = Arc::new(index.encode()?);
    file.stats.packets = index.packets;
    file.index = Some(encoded.clone());
    state.completed = Some(encoded);
    Ok(())
}

pub(super) unsafe extern "win64" fn idx_commit_index(this: usize, info: *mut c_void) -> HRESULT {
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    commit(obj, info).map_or_else(|hr| hr, |()| S_OK)
}

pub(super) unsafe extern "win64" fn idx_get_index_write_space(
    this: usize,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let state = obj.lock();
    let Some(index) = &state.completed else {
        return NOT_COMMITTED;
    };
    out.write_unaligned(index.bytes.len() as u64);
    S_OK
}

pub(super) unsafe extern "win64" fn idx_get_completed_index(
    this: usize,
    buffer: *mut c_void,
    offset: u64,
) -> HRESULT {
    if buffer.is_null() {
        return E_POINTER;
    }
    let Some(obj) = idx_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(index) = obj.lock().completed.clone() else {
        return NOT_COMMITTED;
    };
    let Some(tail) = index.bytes.get(offset as usize..) else {
        return E_INVALIDARG;
    };
    let mut cap = 0u32;
    let hr = com_call_slot(buffer, 7, addr_of_mut!(cap) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if cap == 0 && !tail.is_empty() {
        return MF_E_BUFFERTOOSMALL;
    }
    write_buffer_bytes(buffer, &tail[..tail.len().min(cap as usize)])
}
