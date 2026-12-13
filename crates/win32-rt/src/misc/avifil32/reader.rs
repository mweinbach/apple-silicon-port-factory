//! AVIFileOpenW documents OF_PARSE as a fast properties query. Walk only
//! top-level chunk boundaries for that request. Movie samples and the native
//! index stay on the opened descriptor until the first indexed operation.
//! <https://learn.microsoft.com/windows/win32/api/vfw/nf-vfw-avifileopenw>

use super::*;
use std::fs::File;
use std::io::SeekFrom;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    length: u64,
    modified: SystemTime,
}

impl Stamp {
    fn of(file: &File) -> Result<Self, HRESULT> {
        let meta = file.metadata().map_err(|_| AVIERR_FILEREAD)?;
        Ok(Self {
            length: meta.len(),
            modified: meta.modified().map_err(|_| AVIERR_FILEREAD)?,
        })
    }
}

// Keep all metadata, even chunks following movi or data. The projected
// RIFF has an empty data section so both opens use exactly the same header,
// format and metadata validation. Never expose its physical chunk offsets.
#[derive(Default)]
struct Headers {
    bytes: Vec<u8>,
    wave_length: u32,
    has_index: bool,
}

fn read_bytes(file: &mut File, bytes: &mut Vec<u8>, count: usize) -> Result<(), HRESULT> {
    bytes.try_reserve(count).map_err(|_| AVIERR_MEMORY)?;
    let read = file
        .take(count as u64)
        .read_to_end(bytes)
        .map_err(|_| AVIERR_FILEREAD)?;
    if read == count {
        Ok(())
    } else {
        Err(AVIERR_FILEREAD)
    }
}

fn headers(file: &mut File, kind: Container, length: u64) -> Result<Headers, HRESULT> {
    if length < 12 {
        return Err(AVIERR_BADFORMAT);
    }
    let mut result = Headers::default();
    let bytes = &mut result.bytes;
    read_bytes(file, bytes, 12)?;
    let form = if kind == Container::Wave {
        b"WAVE"
    } else {
        b"AVI "
    };
    if &bytes[..4] != b"RIFF" || &bytes[8..] != form {
        return Err(AVIERR_BADFORMAT);
    }
    let limit = 8 + u64::from(read_le_u32(bytes, 4).unwrap());
    if !(12..=length).contains(&limit) {
        return Err(AVIERR_BADFORMAT);
    }
    let mut cursor = 12;
    let mut saw_index = false;
    while cursor < limit {
        if limit - cursor < 8 {
            return Err(AVIERR_BADFORMAT);
        }
        let mut header = [0; 8];
        file.seek(SeekFrom::Start(cursor))
            .and_then(|_| file.read_exact(&mut header))
            .map_err(|_| AVIERR_FILEREAD)?;
        let id = &header[..4];
        let size = read_le_u32(&header, 4).unwrap();
        let padded = u64::from(size) + u64::from(size & 1);
        // Both operands have been bounded by the classic 32-bit RIFF size.
        cursor += 8 + padded;
        if cursor > limit || (id == b"LIST" && size < 4) {
            return Err(AVIERR_BADFORMAT);
        }
        bytes.try_reserve(12).map_err(|_| AVIERR_MEMORY)?;
        match id {
            b"JUNK" | b"padd" => continue,
            b"idx1" if kind == Container::Avi => {
                if saw_index || size % 16 != 0 {
                    return Err(AVIERR_BADFORMAT);
                }
                saw_index = true;
                result.has_index = size != 0;
            }
            b"LIST" if kind == Container::Avi => {
                let mut list = [0; 4];
                file.read_exact(&mut list).map_err(|_| AVIERR_FILEREAD)?;
                if &list == b"movi" {
                    push_chunk(bytes, *b"LIST", &list);
                } else {
                    bytes.extend_from_slice(&header);
                    bytes.extend_from_slice(&list);
                    read_bytes(file, bytes, padded as usize - 4)?;
                }
            }
            b"data" if kind == Container::Wave => {
                result.wave_length = size;
                push_chunk(bytes, *b"data", &[]);
            }
            _ => {
                bytes.extend_from_slice(&header);
                read_bytes(file, bytes, padded as usize)?;
            }
        }
    }
    let size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(result)
}

pub(super) struct Contents {
    pub flags: u32,
    pub streams: Vec<AviStreamData>,
    pub chunks: Vec<AviChunk>,
    pub layout: metadata::Layout,
}

impl OpenedFile {
    pub(super) fn read_contents(
        &mut self,
        kind: Container,
        writable: bool,
        properties_only: bool,
    ) -> Result<Contents, HRESULT> {
        let file = &mut self.file;
        let stamp = Stamp::of(file)?;
        if self.deferred.is_some_and(|original| original != stamp) {
            // Never assign existing stream handles to a different movie.
            return Err(AVIERR_FILEREAD);
        }
        if stamp.length > u64::from(u32::MAX) + 8 {
            log::warn!("avifil32!AVIFileOpen: file exceeds classic RIFF size");
            return Err(AVIERR_UNSUPPORTED);
        }
        file.rewind().map_err(|_| AVIERR_FILEREAD)?;
        let Headers {
            bytes,
            wave_length,
            has_index,
        } = if properties_only {
            headers(file, kind, stamp.length)?
        } else {
            let mut full = Headers::default();
            read_bytes(file, &mut full.bytes, stamp.length as usize)?;
            full
        };
        if Stamp::of(file)? != stamp {
            return Err(AVIERR_FILEREAD);
        }
        let result = if kind == Container::Wave {
            if writable && read_le_u32(&bytes, 4).is_some_and(|len| 8 + len as usize != bytes.len())
            {
                log::warn!("avifil32!AVIFileOpen: cannot rewrite WAVE with trailing segments");
                return Err(AVIERR_UNSUPPORTED);
            }
            let (mut stream, chunk) = wave::parse(bytes)?;
            let layout = metadata::Layout {
                top: std::mem::take(&mut stream.extra),
                ..Default::default()
            };
            let chunks = if properties_only {
                if wave_length % stream.dw_sample_size != 0 {
                    return Err(AVIERR_BADFORMAT);
                }
                stream.dw_length = wave_length / stream.dw_sample_size;
                stream.dw_suggested_buffer_size = wave_length;
                stream.byte_length = u64::from(wave_length);
                stream.index.clear();
                Vec::new()
            } else {
                vec![chunk]
            };
            Contents {
                flags: 0,
                streams: vec![stream],
                chunks,
                layout,
            }
        } else {
            let parsed = parse_riff_avi(&bytes)?;
            log::debug!(
                "avifil32: parsed AVI ({}x{}, {} frames, {} us/frame, {} idx1 entries)",
                parsed.width,
                parsed.height,
                parsed.total_frames,
                parsed.microsec_per_frame,
                parsed.idx1_count,
            );
            if writable && parsed.layout.unsupported_edits {
                log::warn!("avifil32!AVIFileOpen: refusing a lossy rewrite of extended AVI layout");
                return Err(AVIERR_UNSUPPORTED);
            }
            Contents {
                flags: parsed.flags | if has_index { AVIF_HASINDEX } else { 0 },
                streams: parsed.streams,
                chunks: parsed.chunks,
                layout: parsed.layout,
            }
        };
        self.deferred = properties_only.then_some(stamp);
        Ok(result)
    }
}

impl AviFileState {
    pub(super) fn ensure_samples(&mut self) -> Result<(), HRESULT> {
        let Some(opened) = &mut self.backing else {
            return Ok(());
        };
        if opened.deferred.is_none() {
            return Ok(());
        }
        let edit::Storage::File(kind) = self.storage else {
            return Err(AVIERR_BADHANDLE);
        };
        let contents = opened.read_contents(kind, false, false)?;
        self.flags = contents.flags;
        self.streams = contents.streams;
        self.chunks = contents.chunks;
        self.layout = contents.layout;
        Ok(())
    }
}

// Keep failed reads on native streams separate from third-party COM dispatch.
fn indexed<T>(
    handle: usize,
    samples: bool,
    failure: impl FnOnce(HRESULT) -> T,
    read: impl FnOnce(&AviFileState, &AviStreamData) -> T,
) -> Option<T> {
    let (file, index) = stream_for(handle)?;
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if samples || state.streams.get(index)?.dw_flags & AVISTREAMINFO_FORMATCHANGES != 0 {
        if let Err(hr) = state.ensure_samples() {
            return Some(failure(hr));
        }
    }
    Some(read(&state, state.streams.get(index)?))
}

pub(super) fn with_format(
    handle: usize,
    read: impl FnOnce(&AviFileState, &AviStreamData) -> HRESULT,
) -> Option<HRESULT> {
    indexed(handle, false, |hr| hr, read)
}

pub(super) fn with_samples<T>(
    handle: usize,
    failure: impl FnOnce(HRESULT) -> T,
    read: impl FnOnce(&AviFileState, &AviStreamData) -> T,
) -> Option<T> {
    indexed(handle, true, failure, read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const PCM: [u8; 16] = [1, 0, 1, 0, 64, 31, 0, 0, 64, 31, 0, 0, 1, 0, 8, 0];

    fn movie() -> Vec<u8> {
        let stream = AviStreamData {
            fcc_type: FCC_AUDS,
            fcc_handler: 0,
            dw_rate: 8000,
            dw_sample_size: 1,
            dw_suggested_buffer_size: 5,
            dw_length: 5,
            format: PCM.to_vec(),
            ..Default::default()
        };
        let chunk = AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags: AVIIF_KEYFRAME,
            data: Arc::new(b"ABCDE".to_vec()),
        };
        let mut layout = metadata::Layout::default();
        metadata::Extra::collect(&mut layout.top, b"note", b"odd");
        serialize_riff_avi(&[stream], &[chunk], &layout, 0).unwrap()
    }

    #[test]
    fn inspection_round_trips_fourcc_clock_offsets_and_indexed_dependencies() {
        let codec = u32::from_le_bytes(*b"MJPG");
        let mut format = vec![0u8; 40];
        format[..4].copy_from_slice(&40u32.to_le_bytes());
        format[4..8].copy_from_slice(&3i32.to_le_bytes());
        format[8..12].copy_from_slice(&2i32.to_le_bytes());
        format[12..16].copy_from_slice(&[1, 0, 24, 0]);
        format[16..20].copy_from_slice(&codec.to_le_bytes());
        let source = AviStreamData {
            fcc_handler: codec,
            dw_rate: 30000,
            dw_scale: 1001,
            dw_start: 9,
            dw_length: 2,
            format: format.clone(),
            ..Default::default()
        };
        let frame = |flags, payload: &[u8]| AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: None,
            flags,
            data: Arc::new(payload.to_vec()),
        };
        let mut bytes = serialize_riff_avi(
            &[source],
            &[frame(AVIIF_KEYFRAME, b"odd"), frame(0, b"next")],
            &metadata::Layout::default(),
            0,
        )
        .unwrap();
        let tracks = inspect_avi(&bytes).unwrap();
        assert_eq!(tracks.len(), 1);
        let video = &tracks[0];
        assert_eq!((video.fcc_type, video.fcc_handler), (FCC_VIDS, codec));
        assert_eq!(
            (
                video.rate,
                video.scale,
                video.start,
                video.length,
                video.sample_size
            ),
            (30000, 1001, 9, 2, 0)
        );
        assert_eq!(video.frames.len(), 2);
        for (frame, payload, key) in [
            (&video.frames[0], &b"odd"[..], true),
            (&video.frames[1], &b"next"[..], false),
        ] {
            assert_eq!(frame.key, key);
            assert_eq!(&bytes[frame.offset..frame.offset + frame.length], payload);
            assert_eq!(&bytes[frame.offset - 8..frame.offset - 4], b"00dc");
        }
        assert_eq!(video.frames[1].offset, video.frames[0].offset + 12);
        let index = bytes.windows(4).position(|w| w == b"idx1").unwrap();
        bytes[index + 12..index + 16].copy_from_slice(&0x20u32.to_le_bytes());
        assert!(matches!(inspect_avi(&bytes), Err(AVIERR_UNSUPPORTED)));
        bytes.truncate(index);
        assert!(matches!(inspect_avi(&bytes), Err(AVIERR_BADFORMAT)));
        drop(bytes);
        assert_eq!(video.format, format);

        let mut sound = movie();
        let audio = inspect_avi(&sound).unwrap().remove(0);
        assert_eq!((audio.fcc_type, audio.fcc_handler), (FCC_AUDS, 0));
        assert_eq!(
            (
                audio.rate,
                audio.scale,
                audio.start,
                audio.length,
                audio.sample_size
            ),
            (8000, 1, 0, 5, 1)
        );
        assert_eq!(audio.format, PCM);
        let frame = &audio.frames[0];
        assert_eq!(&sound[frame.offset..frame.offset + frame.length], b"ABCDE");
        let header = sound.windows(4).position(|w| w == b"strh").unwrap();
        sound[header + 40..header + 44].copy_from_slice(&6u32.to_le_bytes());
        assert!(matches!(inspect_avi(&sound), Err(AVIERR_BADFORMAT)));
    }

    fn deferred(stream: usize) -> bool {
        with_stream(stream, |file, s| {
            file.chunks.is_empty()
                && s.index.is_empty()
                && file.backing.as_ref().unwrap().deferred.is_some()
        })
        .unwrap()
    }

    #[test]
    fn parse_reads_properties_and_following_chunks_then_indexes_the_same_descriptor() {
        let root = std::env::temp_dir().join(format!("win32_avi_parse_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviParse", &root);
        let mut wave = b"RIFF\0\0\0\0WAVE".to_vec();
        push_chunk(&mut wave, *b"JUNK", b"abc");
        push_chunk(&mut wave, *b"fmt ", &PCM);
        push_chunk(&mut wave, *b"data", b"ABCDE");
        push_chunk(&mut wave, *b"note", b"odd");
        let size = (wave.len() - 8) as u32;
        wave[4..8].copy_from_slice(&size.to_le_bytes());
        for (name, bytes) in [("file.avi", movie()), ("file.wav", wave)] {
            let target = root.join(name);
            std::fs::write(&target, bytes).unwrap();
            let file = open_avi_file(&format!(r"V:\AviParse\{name}"), OF_PARSE, null()).unwrap();
            unsafe {
                let mut stream = 0;
                let mut data = [0xcc; 206];
                let out = data.as_mut_ptr().add(1);
                let mut n = 3;
                assert_eq!(
                    AVIFileReadData(file, u32::from_le_bytes(*b"note"), out, &mut n),
                    S_OK
                );
                assert_eq!(&data[..5], b"\xccodd\xcc");
                assert_eq!(AVIFileInfoW(file, out, 172), S_OK);
                assert_eq!(read_le_u32(&data, 37), Some(5));
                assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), S_OK);
                assert_eq!(AVIFileRelease(file), 0);
                assert_eq!(AVIStreamInfoW(stream, out, 204), S_OK);
                assert_eq!(read_le_u32(&data, 33), Some(5));
                n = 16;
                assert_eq!(AVIStreamReadFormat(stream, 0, out, &mut n), S_OK);
                assert_eq!(&data[1..17], &PCM);
                assert!(deferred(stream));
                // Replacing the path must not switch the retained source.
                std::fs::rename(&target, root.join(format!("{name}.old"))).unwrap();
                std::fs::write(&target, b"different").unwrap();
                if name.ends_with(".wav") {
                    assert_eq!(AVIStreamBeginStreaming(stream, 0, -1, 1000), S_OK);
                    assert!(!deferred(stream));
                    assert_eq!(AVIStreamEndStreaming(stream), S_OK);
                }
                let mut samples = -1;
                assert_eq!(
                    AVIStreamRead(stream, 1, 3, out, 3, &mut n, &mut samples),
                    S_OK
                );
                assert_eq!((n, samples), (3, 3));
                assert_eq!(&data[1..4], b"BCD");
                assert!(!deferred(stream));
                assert_eq!(AVIStreamRelease(stream), 0);
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parse_rejects_bad_boundaries_and_defers_sample_errors_without_output() {
        let root = std::env::temp_dir().join(format!("win32_avi_parse_bad_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviParseBad", &root);
        let name = r"V:\AviParseBad\bad.avi";
        let target = root.join("bad.avi");
        let mut bad = movie();
        let movi = bad.windows(4).position(|w| w == b"movi").unwrap();
        bad[movi + 8..movi + 12].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&target, &bad).unwrap();
        assert_eq!(open_avi_file(name, 0, null()), Err(AVIERR_BADFORMAT));
        for error in [AVIERR_BADFORMAT, AVIERR_FILEREAD] {
            let file = open_avi_file(name, OF_PARSE, null()).unwrap();
            unsafe {
                let mut stream = 0;
                assert_eq!(AVIFileGetStream(file, &mut stream, 0, 0), S_OK);
                assert_eq!(AVIFileRelease(file), 0);
                assert_eq!(AVIStreamLength(stream), 5);
                if error == AVIERR_FILEREAD {
                    std::fs::write(&target, b"changed").unwrap();
                }
                let mut out = [0xcc; 4];
                let (mut n, mut count) = (-1, -1);
                assert_eq!(
                    AVIStreamRead(stream, 0, 1, out.as_mut_ptr(), 1, &mut n, &mut count),
                    error
                );
                assert_eq!((n, count, out), (0, 0, [0xcc; 4]));
                assert_eq!(AVIStreamFindSample(stream, 0, 0), -1);
                assert_eq!(AVIStreamBeginStreaming(stream, 0, 1, 1000), error);
                assert!(deferred(stream));
                assert_eq!(AVIStreamRelease(stream), 0);
            }
        }
        bad[movi - 4..movi].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&target, bad).unwrap();
        assert_eq!(open_avi_file(name, OF_PARSE, null()), Err(AVIERR_BADFORMAT));
        let _ = std::fs::remove_dir_all(root);
    }
}
