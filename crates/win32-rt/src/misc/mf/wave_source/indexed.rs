//! Offset and timestamp index shared by native byte-stream handlers. All
//! exposed times are signed 100 ns units. Samples stay in decode order.

use super::{
    check_hr, create_source, AudioFile, ComPtr, Packet, MF_E_BYTESTREAM_NOT_SEEKABLE,
    MF_E_INVALID_FILE_FORMAT, MF_E_UNSUPPORTED_BYTESTREAM_TYPE,
};
use crate::com::com_call_slot;
use crate::types::{E_POINTER, HRESULT};
use std::ffi::c_void;

#[derive(Clone, Copy, Debug)]
pub(crate) struct IndexedSample {
    pub offset: u64,
    pub size: u32,
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub clean: bool,
}

pub(crate) struct IndexedStream {
    pub id: u32,
    pub media_type: ComPtr,
    pub samples: Vec<IndexedSample>,
}

pub(super) type Transform = Box<dyn Fn(&[u8], bool) -> Result<Vec<u8>, HRESULT> + Send + Sync>;

pub(super) struct Indexed {
    samples: Vec<IndexedSample>,
    sync: Vec<(i64, usize)>,
    duration: i64,
}

pub(super) enum Timeline {
    Audio(AudioFile),
    Indexed(Indexed),
}

pub(super) struct Input {
    pub id: u32,
    pub media_type: ComPtr,
    pub timeline: Timeline,
    pub transform: Option<Transform>,
}

impl Input {
    pub(super) fn indexed(
        track: IndexedStream,
        length: u64,
        transform: Option<Transform>,
    ) -> Result<Self, HRESULT> {
        let mut duration = 0i64;
        let mut sync = Vec::new();
        let mut previous = None;
        for (i, sample) in track.samples.iter().enumerate() {
            // Reject invalid byte ranges at open, before issuing any reads.
            if sample.size == 0
                || sample.offset > length
                || u64::from(sample.size) > length - sample.offset
                || sample.duration < 0
                || previous.is_some_and(|dts| dts > sample.dts)
            {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
            previous = Some(sample.dts);
            let end = sample
                .pts
                .checked_add(sample.duration)
                .ok_or(MF_E_INVALID_FILE_FORMAT)?;
            duration = duration.max(end);
            if sample.clean {
                sync.push((sample.pts, i));
            }
        }
        if track.samples.is_empty() || duration == 0 {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        sync.sort_unstable();
        Ok(Self {
            id: track.id,
            media_type: track.media_type,
            timeline: Timeline::Indexed(Indexed {
                samples: track.samples,
                sync,
                duration,
            }),
            transform,
        })
    }
}

impl Timeline {
    pub(super) fn len(&self) -> u64 {
        match self {
            Self::Audio(audio) => audio.frame_count,
            Self::Indexed(track) => track.samples.len() as u64,
        }
    }

    pub(super) fn duration(&self) -> i64 {
        self.time(self.len())
    }

    pub(super) fn time(&self, frame: u64) -> i64 {
        match self {
            Self::Audio(audio) => audio.time(frame) as i64,
            Self::Indexed(track) => track
                .samples
                .get(frame as usize)
                .map_or(track.duration, |s| s.pts),
        }
    }

    pub(super) fn seek(&self, timestamp: i64) -> u64 {
        if timestamp <= 0 {
            return 0;
        }
        if timestamp >= self.duration() {
            return self.len();
        }
        match self {
            Self::Audio(audio) => audio.seek(timestamp).unwrap_or(self.len()),
            Self::Indexed(track) => {
                let count = track.sync.partition_point(|(ts, _)| *ts <= timestamp);
                if count == 0 {
                    0
                } else {
                    track.sync[count - 1].1 as u64
                }
            }
        }
    }

    pub(super) fn packet(&self, frame: u64) -> Packet {
        match self {
            Self::Audio(audio) => audio.packet(frame),
            Self::Indexed(track) => {
                let sample = &track.samples[frame as usize];
                Packet {
                    offset: sample.offset,
                    length: sample.size,
                    clean: sample.clean,
                    frames: 1,
                }
            }
        }
    }

    pub(super) fn timing(&self, frame: u64, frames: u64) -> (i64, i64, Option<i64>) {
        match self {
            Self::Audio(audio) => {
                let start = audio.time(frame);
                (
                    start as i64,
                    (audio.time(frame + frames) - start) as i64,
                    None,
                )
            }
            Self::Indexed(track) => {
                let sample = &track.samples[frame as usize];
                (sample.pts, sample.duration, Some(sample.dts))
            }
        }
    }
}

pub(crate) unsafe fn open_indexed_stream(
    stream: *mut c_void,
    mime: &str,
    length: u64,
    tracks: Vec<IndexedStream>,
) -> Result<ComPtr, HRESULT> {
    let bs = ComPtr::retain(stream).ok_or(E_POINTER)?;
    let mut caps = 0u32;
    check_hr(com_call_slot(stream, 3, &mut caps as *mut _ as u64, 0, 0))?;
    if caps & 1 == 0 {
        return Err(MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
    }
    if caps & 4 == 0 {
        return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
    }
    let tracks = tracks
        .into_iter()
        .map(|track| Input::indexed(track, length, None))
        .collect::<Result<Vec<_>, _>>()?;
    create_source(&bs, mime, length, tracks)
}
