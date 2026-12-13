//! IMFASFContentInfo::GetHeaderSize and ParseHeader. The public section
//! includes the 50-byte Data Object prefix preceding the first packet.
//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-imfasfcontentinfo-getheadersize
//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nf-wmcontainer-imfasfcontentinfo-parseheader

use super::*;
use crate::com::ComPtr;
use crate::misc::mferror::MF_S_ASF_PARSEINPROGRESS;
use crate::misc::wmasf::{ASF_DATA_OBJECT, ASF_HEADER_OBJECT, ASF_OBJECT_HEADER_SIZE};

type Hr<T> = Result<T, HRESULT>;
const INVALID: HRESULT = MF_E_ASF_INVALIDDATA;
pub(super) const MAX_SECTION: usize = header::MAX_HEADER + header::DATA_HEADER;

pub(super) fn size(bytes: &[u8]) -> Hr<usize> {
    if bytes.len() < ASF_OBJECT_HEADER_SIZE {
        return Err(MF_E_BUFFERTOOSMALL);
    }
    if bytes[..16] != ASF_HEADER_OBJECT.to_bytes() {
        return Err(INVALID);
    }
    let n = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    if !(ASF_MIN_HEADER_SIZE as u64..=header::MAX_HEADER as u64).contains(&n) {
        return Err(INVALID);
    }
    Ok(n as usize + header::DATA_HEADER)
}

pub(super) struct Pending {
    expected: usize,
    bytes: Vec<u8>,
    // ParseHeader retains each supplied buffer until the section is complete.
    pins: Vec<ComPtr>,
}

struct Parsing<'a> {
    owner: &'a AsfContentInfoObj,
    pending: Option<Pending>,
}

impl<'a> Parsing<'a> {
    fn enter(owner: &'a AsfContentInfoObj) -> Hr<Self> {
        let mut st = owner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.parsing {
            return Err(MF_E_NOTACCEPTING);
        }
        st.parsing = true;
        Ok(Self {
            owner,
            pending: st.pending.take(),
        })
    }
}

impl Drop for Parsing<'_> {
    fn drop(&mut self) {
        let mut st = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending = self.pending.take();
        st.parsing = false;
    }
}

// Parse and cross-check the enclosing section before publishing any metadata.
// The Data Object's size includes payload but the section itself stops at the
// first packet. A broadcast object can leave the packet count unspecified.
fn validate(bytes: &[u8]) -> Hr<AsfHeaderInfo> {
    let split = bytes
        .len()
        .checked_sub(header::DATA_HEADER)
        .ok_or(INVALID)?;
    let (head, data) = bytes.split_at(split);
    source::validate_children(head, false)?;
    let info = parse_asf_header(head)?;
    if info.header_size != split as u64
        || info.streams.is_empty()
        || data[..16] != ASF_DATA_OBJECT.to_bytes()
        || data[24..40] != info.file_id.to_bytes()
    {
        return Err(INVALID);
    }
    let n = u64::from_le_bytes(data[16..24].try_into().unwrap());
    let count = u64::from_le_bytes(data[40..48].try_into().unwrap());
    if info.flags & 1 == 0 {
        let size = n.checked_sub(header::DATA_HEADER as u64).ok_or(INVALID)?;
        if count != info.data_packets_count
            || info.header_size.checked_add(n).ok_or(INVALID)? > info.file_size
            || size
                < count
                    .checked_mul(info.min_packet_size as u64)
                    .ok_or(INVALID)?
            || size
                > count
                    .checked_mul(info.max_packet_size as u64)
                    .ok_or(INVALID)?
        {
            return Err(INVALID);
        }
    }
    Ok(info)
}

pub(super) unsafe fn parse(
    obj: &AsfContentInfoObj,
    buffer: *mut c_void,
    offset: u64,
) -> Hr<HRESULT> {
    let off = usize::try_from(offset).map_err(|_| E_INVALIDARG)?;
    if off >= MAX_SECTION {
        return Err(E_INVALIDARG);
    }
    let mut claim = Parsing::enter(obj)?;
    if off == 0 {
        let mut bytes = sink_io::read_buffer_prefix(buffer, MAX_SECTION)?;
        if bytes.len() < ASF_MIN_HEADER_SIZE {
            return Err(MF_E_BUFFERTOOSMALL);
        }
        let expected = size(&bytes)?;
        bytes.truncate(expected);
        claim.pending = Some(Pending {
            expected,
            bytes,
            pins: Vec::new(),
        });
    } else {
        let pending = claim.pending.as_mut().ok_or(INVALID)?;
        if off != pending.bytes.len() {
            return Err(INVALID);
        }
        let bytes = sink_io::read_buffer_prefix(buffer, pending.expected - off)?;
        if bytes.is_empty() {
            return Err(MF_E_BUFFERTOOSMALL);
        }
        pending
            .bytes
            .try_reserve(bytes.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        pending.bytes.extend_from_slice(&bytes);
    }
    let pending = claim.pending.as_mut().ok_or(INVALID)?;
    if pending.bytes.len() < pending.expected {
        pending.pins.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        pending.pins.push(ComPtr::retain(buffer).ok_or(E_POINTER)?);
        return Ok(MF_S_ASF_PARSEINPROGRESS);
    }
    let complete = claim.pending.take().ok_or(INVALID)?;
    let parsed = validate(&complete.bytes)?;
    let profile = build_profile_from_asf_info(&parsed)?;
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.packet_size = parsed.max_packet_size;
        st.file_id = parsed.file_id;
        st.stats = header::Stats {
            packets: parsed.data_packets_count,
            duration: parsed.play_duration_100ns,
            max_bitrate: parsed.max_bitrate,
        };
        st.index = None;
        st.header_info = Some(parsed);
        st.raw_header = complete.bytes;
        st.profile.replace(profile)
    };
    // Release previous state and all guest buffers without the object lock.
    drop(claim);
    drop(old);
    drop(complete.pins);
    Ok(S_OK)
}
