//! Media Foundation sample metadata and conversion at ASF packet boundaries.

use super::*;
use crate::com::ComPtr;
use crate::misc::mferror::{MF_E_ASF_INVALIDDATA, MF_E_UNSUPPORTED_REPRESENTATION};
use crate::misc::mfreadwrite::MFSampleExtension_CleanPoint;
use std::ptr::addr_of_mut;

const LATE_SAMPLE: HRESULT = 0xc00d_4652u32 as HRESULT;
type Hr<T> = Result<T, HRESULT>;

pub(super) struct Layout {
    pub file_id: Option<Guid>,
    pub streams: u128,
    pub audio: u128,
    pub packet_size: usize,
    pub preroll_ms: u32,
    pub max_bitrate: u32,
    pub bytes_per_second: [u32; 128],
}

impl Layout {
    pub(super) fn empty() -> Self {
        Self {
            file_id: None,
            streams: 0,
            audio: 0,
            packet_size: packet::DEFAULT_SIZE,
            preroll_ms: 0,
            max_bitrate: 0,
            bytes_per_second: [0; 128],
        }
    }

    pub(super) fn add(&mut self, spec: &header::Stream) {
        self.streams |= 1u128 << spec.number;
        if spec.kind == ASF_AUDIO_MEDIA {
            self.audio |= 1u128 << spec.number;
            self.bytes_per_second[spec.number as usize] = spec.bitrate / 8;
        }
    }

    pub(super) fn contains(&self, id: u16) -> bool {
        (1..=127).contains(&id) && self.streams & (1u128 << id) != 0
    }

    pub(super) unsafe fn load(info: *mut c_void, writing: bool) -> Hr<Self> {
        let identity =
            native_info(info).map(|c| c.state.lock().unwrap_or_else(|e| e.into_inner()).file_id);
        let profile = receive_com(|out| com_call_slot(info, 6, out as u64, 0, 0))?;
        let mut layout = Self::empty();
        for (number, mt) in formats::media(profile.as_ptr(), writing)? {
            if writing {
                layout.add(&formats::spec(number, mt.as_ptr())?);
            } else {
                layout.streams |= 1u128 << number;
            }
        }
        let parsed = if let Some(c) = native_info(info) {
            let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
            if identity != Some(st.file_id) || st.parsing {
                return Err(MF_E_NOTACCEPTING);
            }
            layout.file_id = identity;
            layout.packet_size = st.packet_size as usize;
            st.header_info.clone()
        } else {
            // Never cast a caller's content object to the runtime layout.
            let mut size = 0u32;
            check_hr(com_call_slot(info, 5, 0, addr_of_mut!(size) as u64, 0))?;
            if size < ASF_MIN_HEADER_SIZE as u32 || size as usize > header_input::MAX_SECTION {
                return Err(MF_E_ASF_INVALIDDATA);
            }
            let buf = receive_com(|out| MFCreateMemoryBuffer(size, out))?;
            check_hr(com_call_slot(
                info,
                5,
                buf.as_usize() as u64,
                addr_of_mut!(size) as u64,
                0,
            ))?;
            Some(parse_asf_header(&read_buffer_bytes(buf.as_ptr())?)?)
        };
        if let Some(header) = parsed {
            if header.is_protected {
                log::warn!("ASF packet processing: protected content is unavailable");
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
            if header.min_packet_size != header.max_packet_size {
                log::warn!("ASF packet processing: variable packet sizes are unsupported");
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
            layout.packet_size = header.max_packet_size as usize;
            layout.max_bitrate = header.max_bitrate;
            // Re-multiplexing regenerates a native header with zero preroll.
            // The input preroll only applies when decoding existing packets.
            if !writing {
                layout.preroll_ms =
                    u32::try_from(header.preroll_ms).map_err(|_| MF_E_ASF_INVALIDDATA)?;
            }
        }
        if !(29..=16 * 1024 * 1024).contains(&layout.packet_size) {
            return Err(MF_E_ASF_INVALIDDATA);
        }
        Ok(layout)
    }
}

pub(super) unsafe fn native_info<'a>(info: *mut c_void) -> Option<&'a AsfContentInfoObj> {
    if info.is_null()
        || !info.cast::<AsfContentInfoObj>().is_aligned()
        || info.cast::<*const usize>().read_unaligned() != asf_content_info_vtable().as_ptr()
    {
        return None;
    }
    ci_ref(info as usize)
}

pub(super) struct Input {
    pub timestamp: i64,
    duration: Option<u64>,
    clean: Option<bool>,
    data: Vec<u8>,
}

impl Input {
    pub(super) unsafe fn read(sample: *mut c_void, adjustment: i64) -> Hr<Self> {
        let mut pts = 0i64;
        let mut duration = 0i64;
        let mut key = 0u32;
        check_hr(com_call_slot(sample, 35, addr_of_mut!(pts) as u64, 0, 0))?;
        let timestamp = pts.checked_add(adjustment).ok_or(MF_E_ASF_OUTOFRANGE)?;
        let duration = (com_call_slot(sample, 37, addr_of_mut!(duration) as u64, 0, 0) >= 0)
            .then(|| u64::try_from(duration).map_err(|_| E_INVALIDARG))
            .transpose()?;
        let clean = (com_call_slot(
            sample,
            7,
            &MFSampleExtension_CleanPoint as *const Guid as u64,
            addr_of_mut!(key) as u64,
            0,
        ) >= 0)
            .then_some(key != 0);
        let data = read_sample_bytes(sample)?;
        if data.is_empty() {
            return Err(MF_E_ASF_MISSINGDATA);
        }
        Ok(Self {
            timestamp,
            duration,
            clean,
            data,
        })
    }
}

#[derive(Clone)]
pub(super) struct Encoder {
    pub frames: [u32; 128],
    pub stats: header::Stats,
    pub last_send: Option<u32>,
}

impl Encoder {
    pub(super) fn new() -> Self {
        Self {
            frames: [0; 128],
            stats: header::Stats::default(),
            last_send: None,
        }
    }

    pub(super) fn packetize(
        &mut self,
        layout: &Layout,
        id: u16,
        input: &Input,
    ) -> Hr<Vec<Vec<u8>>> {
        if !layout.contains(id) {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        let pts = u64::try_from(input.timestamp).map_err(|_| LATE_SAMPLE)?;
        let send = u32::try_from(pts / 10_000).map_err(|_| MF_E_ASF_OUTOFRANGE)?;
        if self.last_send.is_some_and(|t| t > send) {
            return Err(LATE_SAMPLE);
        }
        let pts_ms = send
            .checked_add(layout.preroll_ms)
            .ok_or(MF_E_ASF_OUTOFRANGE)?;
        let rate = layout.bytes_per_second[id as usize];
        let duration = input.duration.unwrap_or_else(|| {
            (input.data.len() as u64 * 10_000_000)
                .checked_div(rate as u64)
                .unwrap_or(0)
        });
        let stamp = packet::Stamp {
            stream: id,
            clean: input.clean.unwrap_or(layout.audio & (1u128 << id) != 0),
            object: self.frames[id as usize],
            pts_ms,
            duration_ms: (duration / 10_000).min(u16::MAX as u64) as u16,
        };
        let packets = packet::encode(stamp, send, &input.data, layout.packet_size)?;
        let end = pts.checked_add(duration).ok_or(MF_E_ASF_OUTOFRANGE)?;
        self.stats.packets = self
            .stats
            .packets
            .checked_add(packets.len() as u64)
            .ok_or(MF_E_ASF_OUTOFRANGE)?;
        self.stats.duration = self.stats.duration.max(end);
        if duration > 0 {
            let bits = (packets.len() as u128 * layout.packet_size as u128 * 80_000_000)
                / duration as u128;
            self.stats.max_bitrate = self
                .stats
                .max_bitrate
                .max(bits.min(u32::MAX as u128) as u32);
        }
        self.frames[id as usize] = self.frames[id as usize].saturating_add(1);
        self.last_send = Some(send);
        Ok(packets)
    }
}

pub(super) unsafe fn sample(bytes: &[u8], time: i64) -> Hr<ComPtr> {
    let sample = receive_com(|out| MFCreateSample(out))?;
    let size = u32::try_from(bytes.len()).map_err(|_| MF_E_ASF_INVALIDDATA)?;
    let buffer = receive_com(|out| MFCreateMemoryBuffer(size, out))?;
    check_hr(write_buffer_bytes(buffer.as_ptr(), bytes))?;
    check_hr(com_call_slot(
        sample.as_ptr(),
        42,
        buffer.as_usize() as u64,
        0,
        0,
    ))?;
    check_hr(com_call_slot(sample.as_ptr(), 36, time as u64, 0, 0))?;
    Ok(sample)
}

pub(super) unsafe fn frame_sample(frame: &packet::Frame, preroll: u32) -> Hr<ComPtr> {
    let time = (i64::from(frame.stamp.pts_ms) - i64::from(preroll)) * 10_000;
    let sample = sample(&frame.bytes, time)?;
    if frame.stamp.clean {
        check_hr(com_call_slot(
            sample.as_ptr(),
            21,
            &MFSampleExtension_CleanPoint as *const Guid as u64,
            1,
            0,
        ))?;
    }
    if frame.stamp.duration_ms != 0 {
        check_hr(com_call_slot(
            sample.as_ptr(),
            38,
            u64::from(frame.stamp.duration_ms) * 10_000,
            0,
            0,
        ))?;
    }
    Ok(sample)
}
