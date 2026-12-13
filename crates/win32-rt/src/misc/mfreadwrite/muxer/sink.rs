//! ISO base media file output for the fixed-stream IMFMediaSink factories.
//! Reuse the URL writer's track descriptions, codec configuration, timestamp
//! conversion and bytestream ownership. For fragmented MP4 write one track
//! run per submitted sample (ISO/IEC 14496-12 clauses 8.8.2 through 8.8.12).

use super::*;
use crate::com::{com_call_add_ref, guid, Guid};
use crate::misc::mferror::{MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_INVALIDMEDIATYPE};
use crate::misc::mfreadwrite::{writer::mp4_sink_track, MFSampleExtension_CleanPoint};
use crate::types::S_OK;

const DECODE_TIMESTAMP: Guid = guid("73a954d4-09e2-4861-befc-94bd97c08e6e");

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Mp4Mode {
    File,
    ThreeGp,
    Fragmented,
}

pub(super) struct Direct {
    mode: Mp4Mode,
    initialized: bool,
    sequence: u32,
    // A two-stream file sink accepts at most one video and one audio stream.
    last_decode_time: [Option<u64>; 2],
    decode_timestamp: Option<u64>,
}

impl Direct {
    fn new(mode: Mp4Mode) -> Self {
        Self {
            mode,
            initialized: false,
            sequence: 0,
            last_decode_time: [None; 2],
            decode_timestamp: None,
        }
    }
}

pub(crate) struct Mp4Sink {
    muxer: ContainerMuxer,
    failure: HRESULT,
}

impl Mp4Sink {
    pub(crate) unsafe fn open(
        stream: *mut c_void,
        mode: Mp4Mode,
        types: &[*mut c_void],
    ) -> Result<Self, HRESULT> {
        if !(1..=2).contains(&types.len()) {
            return Err(E_INVALIDARG);
        }
        let mut formats = Vec::new();
        for &mt in types {
            let format = mp4_sink_track(mt).map_err(|hr| {
                log::warn!(target:"mf", "MP4 media sink cannot build the track description ({hr:#x})");
                MF_E_INVALIDMEDIATYPE
            })?;
            if mode == Mp4Mode::ThreeGp
                && !matches!(
                    format,
                    TrackFormat::AudioAac { .. } | TrackFormat::VideoH264 { .. }
                )
            {
                log::warn!(target:"mf", "MFCreate3GPMediaSink supports AAC and AVC track descriptions");
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            formats.push(format);
        }
        com_call_add_ref(stream);
        let target = OutputTarget::from_byte_stream(stream)?;
        if !matches!(target, OutputTarget::SeekableByteStream { .. }) {
            return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
        }
        let mut muxer = ContainerMuxer::new(ContainerKind::Mp4, target);
        muxer.direct = Some(Box::new(Direct::new(mode)));
        for format in formats {
            muxer.add_track(format);
        }
        Ok(Self {
            muxer,
            failure: S_OK,
        })
    }

    pub(crate) fn started(&self) -> bool {
        self.muxer.started || self.failure < 0
    }

    fn begin(&mut self) -> Result<(), HRESULT> {
        if self.failure < 0 {
            return Err(self.failure);
        }
        if !self.muxer.started {
            if let Err(hr) = self.muxer.begin() {
                self.failure = hr;
                return Err(hr);
            }
        }
        Ok(())
    }

    pub(crate) unsafe fn sample(
        &mut self,
        index: usize,
        sample: *mut c_void,
        bytes: &[u8],
    ) -> Result<u64, HRESULT> {
        if bytes.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut pts = 0i64;
        let hr = com_call_slot(sample, 35, &mut pts as *mut i64 as u64, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
        let mut duration = 0i64;
        let _ = com_call_slot(sample, 37, &mut duration as *mut i64 as u64, 0, 0);
        if duration < 0 {
            return Err(E_INVALIDARG);
        }
        let mut clean = 0u32;
        let key = com_call_slot(
            sample,
            7,
            &MFSampleExtension_CleanPoint as *const Guid as u64,
            &mut clean as *mut u32 as u64,
            0,
        ) >= 0
            && clean != 0;
        if let Some(direct) = self.muxer.direct.as_mut() {
            if direct.mode == Mp4Mode::Fragmented {
                let mut dts = 0u64;
                let hr = com_call_slot(
                    sample,
                    8,
                    &DECODE_TIMESTAMP as *const Guid as u64,
                    &mut dts as *mut u64 as u64,
                    0,
                );
                direct.decode_timestamp = (hr >= 0).then_some(dts);
            }
        }
        self.begin()?;
        let before = self.muxer.target.position()?;
        let result =
            self.muxer
                .write_sample(index, bytes, pts, duration, key, PacketFraming::Passthrough);
        // Never append a second sample or report successful finalization over
        // a partially written box. Malformed samples rejected before I/O can retry.
        if let Err(hr) = result {
            if self.muxer.target.position()? != before {
                self.failure = hr;
            }
        }
        result
    }

    pub(crate) fn finalize(mut self) -> Result<(), HRESULT> {
        self.begin()?;
        if !self.muxer.ready_for_metadata() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        self.muxer.finalize()
    }
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_be_bytes()).collect()
}

fn ticks(value: u64, scale: u32) -> Result<u64, HRESULT> {
    u64::try_from((value as u128 * scale as u128 + 5_000_000) / 10_000_000)
        .map_err(|_| E_INVALIDARG)
}

impl ContainerMuxer {
    pub(super) fn brand(&self) -> &'static [u8; 4] {
        match self.direct.as_ref().map(|d| d.mode) {
            Some(Mp4Mode::Fragmented) => b"iso6",
            Some(Mp4Mode::ThreeGp) => b"3gp6",
            _ => b"isom",
        }
    }

    pub(super) fn fragmented(&self) -> bool {
        self.direct
            .as_ref()
            .is_some_and(|d| d.mode == Mp4Mode::Fragmented)
    }

    fn ready_for_metadata(&self) -> bool {
        self.tracks.iter().all(|track| match &track.format {
            TrackFormat::VideoH264 {
                avcc,
                sps_list,
                pps_list,
                ..
            } => avcc.is_some() || build_avcc_from_sps_pps(sps_list, pps_list).is_some(),
            TrackFormat::VideoHevc {
                hvcc,
                vps_list,
                sps_list,
                pps_list,
                ..
            } => {
                hvcc.is_some() || build_hvcc_from_param_sets(vps_list, sps_list, pps_list).is_some()
            }
            _ => true,
        })
    }

    pub(super) fn fragment_header(&mut self) -> Result<(), HRESULT> {
        let direct = self.direct.as_ref().ok_or(E_FAIL)?;
        if direct.initialized {
            return Ok(());
        }
        // Initial samples may have provided AVC parameter sets in-band.
        if !self.ready_for_metadata() {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let mut moov = self.build_mp4_moov();
        let mut mvex = Vec::new();
        for id in 1..=self.tracks.len() {
            write_mp4_box(&mut mvex, *b"trex", &words(&[0, id as u32, 1, 0, 0, 0]));
        }
        write_mp4_box(&mut moov, *b"mvex", &mvex);
        let size = u32::try_from(moov.len()).map_err(|_| E_INVALIDARG)?;
        moov[..4].copy_from_slice(&size.to_be_bytes());
        self.target.write_all(&moov)?;
        self.direct.as_mut().ok_or(E_FAIL)?.initialized = true;
        Ok(())
    }

    pub(super) fn fragment(
        &mut self,
        index: usize,
        data: &[u8],
        pts: i64,
        duration: i64,
        key: bool,
    ) -> Result<u64, HRESULT> {
        let track = self.tracks.get(index).ok_or(E_INVALIDARG)?;
        let (video, scale, default_ticks, _, _) = mp4_description(&track.format);
        let direct = self.direct.as_ref().ok_or(E_FAIL)?;
        let sequence = direct.sequence.checked_add(1).ok_or(E_FAIL)?;
        let size = u32::try_from(data.len()).map_err(|_| E_INVALIDARG)?;
        let box_size = size.checked_add(8).ok_or(E_INVALIDARG)?;
        let pts = u64::try_from(pts).map_err(|_| E_INVALIDARG)?;
        let dts = direct.decode_timestamp.unwrap_or(pts);
        let base = ticks(dts, scale)?;
        let last = *direct.last_decode_time.get(index).ok_or(E_INVALIDARG)?;
        if last.is_some_and(|v| v > base) {
            return Err(E_INVALIDARG);
        }
        let composition =
            i32::try_from(ticks(pts, scale)? as i128 - base as i128).map_err(|_| E_INVALIDARG)?;
        let duration = if duration > 0 {
            let end = dts.checked_add(duration as u64).ok_or(E_INVALIDARG)?;
            u32::try_from((ticks(end, scale)? - base).max(1)).map_err(|_| E_INVALIDARG)?
        } else if let TrackFormat::AudioPcm {
            channels,
            bits_per_sample,
            ..
        } = track.format
        {
            let align = (channels as u32 * bits_per_sample as u32 / 8).max(1);
            if size % align != 0 {
                return Err(E_INVALIDARG);
            }
            size / align
        } else {
            default_ticks
        };
        let sample_flags = if key || !video {
            0x0200_0000
        } else {
            0x0101_0000
        };
        let mut body = Vec::new();
        write_mp4_box(&mut body, *b"mfhd", &words(&[0, sequence]));
        let mut traf = Vec::new();
        // default-base-is-moof, with a signed composition time offset in trun v1.
        write_mp4_box(
            &mut traf,
            *b"tfhd",
            &words(&[0x0002_0000, index as u32 + 1]),
        );
        write_mp4_box(
            &mut traf,
            *b"tfdt",
            &words(&[0x0100_0000, (base >> 32) as u32, base as u32]),
        );
        let patch = 8 + body.len() + 8 + traf.len() + 16;
        write_mp4_box(
            &mut traf,
            *b"trun",
            &words(&[
                0x0100_0f01,
                1,
                0,
                duration,
                size,
                sample_flags,
                composition as u32,
            ]),
        );
        write_mp4_box(&mut body, *b"traf", &traf);
        let mut moof = Vec::new();
        write_mp4_box(&mut moof, *b"moof", &body);
        let offset = (moof.len() + 8) as u32;
        moof[patch..patch + 4].copy_from_slice(&offset.to_be_bytes());
        moof.extend_from_slice(&box_size.to_be_bytes());
        moof.extend_from_slice(b"mdat");
        self.fragment_header()?;
        self.target.write_all(&moof)?;
        self.target.write_all(data)?;
        let direct = self.direct.as_mut().ok_or(E_FAIL)?;
        direct.sequence = sequence;
        direct.last_decode_time[index] = Some(base);
        Ok(data.len() as u64)
    }
}
