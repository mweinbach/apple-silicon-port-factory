// Stream clock and WAVE chunk handling adapted from Wine 12.0-rc2
// dlls/avifil32/wavfile.c, Copyright 2002 Michael Günnewig,
// LGPL-2.1-or-later.
//! Read and write single-stream RIFF/WAVE files.

use super::*;

// A WAVEFORMATEX or WAVEFORMATEXTENSIBLE describing fixed-size PCM or
// IEEE-float samples. In VfW a sample is one complete multichannel block.
pub(super) fn clock(fmt: &[u8]) -> Result<(u32, u32), i32> {
    let tag = read_le_u16(fmt, 0).ok_or(AVIERR_BADFORMAT)?;
    let channels = read_le_u16(fmt, 2).ok_or(AVIERR_BADFORMAT)?;
    let samples = read_le_u32(fmt, 4).ok_or(AVIERR_BADFORMAT)?;
    let rate = read_le_u32(fmt, 8).ok_or(AVIERR_BADFORMAT)?;
    let block = read_le_u16(fmt, 12).ok_or(AVIERR_BADFORMAT)?;
    let bits = read_le_u16(fmt, 14).ok_or(AVIERR_BADFORMAT)?;
    if fmt.len() != 16 {
        let extra = read_le_u16(fmt, 16).ok_or(AVIERR_BADFORMAT)?;
        if usize::from(extra) + 18 > fmt.len() {
            return Err(AVIERR_BADFORMAT);
        }
    }
    let tag = match tag {
        0xfffe => {
            if read_le_u16(fmt, 16).unwrap_or(0) < 22 || read_le_u16(fmt, 18).unwrap_or(0) > bits {
                return Err(AVIERR_BADFORMAT);
            }
            let subtype = fmt.get(24..40).ok_or(AVIERR_BADFORMAT)?;
            if subtype == guid("00000001-0000-0010-8000-00aa00389b71").to_bytes() {
                1
            } else if subtype == guid("00000003-0000-0010-8000-00aa00389b71").to_bytes() {
                3
            } else {
                log::warn!("avifil32: unsupported WAVEFORMATEXTENSIBLE subtype");
                return Err(AVIERR_UNSUPPORTED);
            }
        }
        other => other,
    };
    match tag {
        1 if matches!(bits, 8 | 16 | 24 | 32) => {}
        3 if matches!(bits, 32 | 64) => {}
        1 | 3 => return Err(AVIERR_BADFORMAT),
        _ => {
            log::warn!("avifil32: unsupported WAVE format tag={tag:#x}");
            return Err(AVIERR_UNSUPPORTED);
        }
    }
    if channels == 0
        || samples == 0
        || channels.checked_mul(bits / 8) != Some(block)
        || samples.checked_mul(u32::from(block)) != Some(rate)
    {
        return Err(AVIERR_BADFORMAT);
    }
    Ok((rate, u32::from(block)))
}

pub(super) fn parse(mut bytes: Vec<u8>) -> Result<(AviStreamData, AviChunk), i32> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(AVIERR_BADFORMAT);
    }
    let limit = 8 + read_le_u32(&bytes, 4).ok_or(AVIERR_BADFORMAT)? as usize;
    if !(12..=bytes.len()).contains(&limit) {
        return Err(AVIERR_BADFORMAT);
    }
    let mut format = None;
    let mut data = None;
    let mut has_fact = false;
    let mut extra = Vec::new();
    for child in metadata::children(&bytes[12..limit]) {
        let metadata::Child { id, start, payload } = child?;
        let start = 12 + start;
        let end = start + payload.len();
        match id {
            b"fmt " if format.is_none() => format = Some(payload.to_vec()),
            b"data" if data.is_none() => data = Some(start..end),
            b"fmt " | b"data" => return Err(AVIERR_BADFORMAT),
            b"fact" => {
                if has_fact || payload.len() < 4 {
                    return Err(AVIERR_BADFORMAT);
                }
                has_fact = true;
                metadata::Extra::collect(&mut extra, id, payload);
            }
            b"LIST" if payload.starts_with(b"wavl") => {
                log::warn!("avifil32!AVIFileOpen: segmented WAVE data requires a wavl reader");
                return Err(AVIERR_UNSUPPORTED);
            }
            _ => metadata::Extra::collect(&mut extra, id, payload),
        }
    }
    let format = format.ok_or(AVIERR_BADFORMAT)?;
    let (rate, block) = clock(&format)?;
    let data = data.ok_or(AVIERR_BADFORMAT)?;
    let length = u32::try_from(data.len()).map_err(|_| AVIERR_BADSIZE)?;
    if length % block != 0 {
        return Err(AVIERR_BADFORMAT);
    }
    let stream = AviStreamData {
        fcc_type: FCC_AUDS,
        fcc_handler: 0,
        dw_scale: block,
        dw_rate: rate,
        dw_length: length / block,
        dw_suggested_buffer_size: length,
        dw_sample_size: block,
        index: vec![(0, 0)],
        byte_length: u64::from(length),
        format,
        extra,
        ..Default::default()
    };
    let offset = data.start as u64;
    bytes.copy_within(data, 0);
    bytes.truncate(length as usize);
    Ok((
        stream,
        AviChunk {
            stream_idx: 0,
            suffix: None,
            payload_offset: Some(offset),
            flags: AVIIF_KEYFRAME,
            data: Arc::new(bytes),
        },
    ))
}

pub(super) fn has_markers(extras: &[metadata::Extra]) -> bool {
    extras.iter().any(|e| {
        matches!(&e.id, b"cue " | b"plst" | b"smpl")
            || (e.id == *b"LIST" && e.payload.starts_with(b"adtl"))
    })
}

pub(super) fn update_fact(file: &mut AviFileState) {
    if let Some(fact) = file.layout.top.iter_mut().find(|e| e.id == *b"fact") {
        fact.payload[..4].copy_from_slice(&file.streams[0].dw_length.to_le_bytes());
    }
}

fn fact<'a>(stream: &'a AviStreamData, extras: &'a [metadata::Extra]) -> Option<&'a [u8]> {
    stream
        .extra
        .iter()
        .chain(extras)
        .find(|e| e.id == *b"fact")
        .map(|e| e.payload.as_slice())
        .or_else(|| (read_le_u16(&stream.format, 0) != Some(1)).then_some(&[0u8; 4]))
}

// Physical location of the first sample in files produced by serialize.
// The fmt and optional fact chunks precede data. Private chunks follow it.
fn data_offset(stream: &AviStreamData, extras: &[metadata::Extra]) -> u64 {
    let chunk = |data: &[u8]| 8 + data.len() as u64 + (data.len() as u64 & 1);
    12 + chunk(&stream.format) + fact(stream, extras).map_or(0, chunk) + 8
}

pub(super) fn serialize(
    streams: &[AviStreamData],
    chunks: &[AviChunk],
    extras: &[metadata::Extra],
) -> Result<Vec<u8>, HRESULT> {
    let [stream] = streams else {
        return Err(AVIERR_UNSUPPORTED);
    };
    if stream.fcc_type != FCC_AUDS {
        return Err(AVIERR_UNSUPPORTED);
    }
    let (rate, block) = clock(&stream.format)?;
    if stream.dw_sample_size != block
        || u64::from(rate) * u64::from(stream.dw_scale)
            != u64::from(block) * u64::from(stream.dw_rate)
    {
        return Err(AVIERR_BADFORMAT);
    }
    let data = u64::from(stream.dw_length) * u64::from(block);
    if data != stream.byte_length
        || chunks.iter().any(|c| c.stream_idx != 0)
        || chunks.iter().map(|c| c.data.len() as u64).sum::<u64>() != data
    {
        return Err(AVIERR_BADFORMAT);
    }
    // WAVE has one contiguous data chunk even when the input came from
    // many interleaved movie records. Padding belongs only at the end.
    let header = data_offset(stream, extras);
    let mut size = header + data + (data & 1);
    let extra = stream
        .extra
        .iter()
        .chain(extras)
        .filter(|e| e.id != *b"fact");
    for e in extra.clone() {
        if matches!(&e.id, b"fmt " | b"data" | b"RIFF")
            || (e.id == *b"LIST" && e.payload.starts_with(b"wavl"))
        {
            return Err(AVIERR_UNSUPPORTED);
        }
        let len = e.payload.len() as u64;
        size += 8 + len + (len & 1);
    }
    if size > u64::from(u32::MAX) {
        return Err(AVIERR_BADSIZE);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(|_| AVIERR_MEMORY)?;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((size - 8) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    push_chunk(&mut bytes, *b"fmt ", &stream.format);
    if let Some(payload) = fact(stream, extras) {
        // Only the leading DWORD is the sample count. Preserve extensions.
        if payload.len() < 4 {
            return Err(AVIERR_BADFORMAT);
        }
        let at = bytes.len() + 8;
        push_chunk(&mut bytes, *b"fact", payload);
        bytes[at..at + 4].copy_from_slice(&stream.dw_length.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data as u32).to_le_bytes());
    debug_assert_eq!(bytes.len() as u64, header);
    for c in chunks {
        bytes.extend_from_slice(&c.data);
    }
    if data & 1 != 0 {
        bytes.push(0);
    }
    for e in extra {
        e.emit(&mut bytes);
    }
    debug_assert_eq!(bytes.len() as u64, size);
    Ok(bytes)
}

pub(super) fn find(
    file: &AviFileState,
    stream: &AviStreamData,
    position: i32,
    flags: u32,
) -> Option<i32> {
    if flags & !0xf07d != 0 || flags & 5 == 5 || stream.format.is_empty() {
        return None;
    }
    let from_start = flags & 8 != 0;
    let mut sample = if from_start {
        0
    } else {
        u64::try_from(position).ok()?
    };
    if flags & 0x40 != 0 {
        // WAVE has a single format, valid from the beginning of the file.
        if flags & 1 != 0 && sample != 0 {
            return None;
        }
        sample = 0;
    }
    if sample >= u64::from(stream.dw_length) {
        return None;
    }
    let block = u64::from(stream.dw_sample_size);
    let result = match flags & 0xf000 {
        0 => sample,
        0x1000 | 0x3000 => block,
        0x2000 => {
            let base = file
                .chunks
                .first()?
                .payload_offset
                .unwrap_or_else(|| data_offset(stream, &file.layout.top));
            base + block * sample
        }
        _ => return None, // WAVE has no physical index.
    };
    i32::try_from(result).ok()
}

pub(super) fn from_memory(
    data: *const u8,
    size: usize,
) -> Result<(AviStreamData, AviChunk), HRESULT> {
    let mut header = [0; 12];
    if size < header.len() || !crate::crash::safe_read(data as u64, &mut header) {
        return Err(AVIERR_BADFORMAT);
    }
    let len = 8 + u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" || !(12..=size).contains(&len) {
        return Err(AVIERR_BADFORMAT);
    }
    if len > i32::MAX as usize {
        return Err(AVIERR_BADSIZE);
    }
    parse(copy_avi_input(data, len)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{GlobalAlloc, GlobalFlags, GlobalFree, GlobalLock, GlobalUnlock};
    const CF_RIFF: u32 = 11;
    const CF_WAVE: u32 = 12;
    use std::ptr::null_mut;

    fn wave() -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
        push_chunk(&mut bytes, *b"JUNK", &[1, 2, 3]);
        push_chunk(
            &mut bytes,
            *b"fmt ",
            &[1, 0, 2, 0, 0x40, 0x1f, 0, 0, 0, 0x7d, 0, 0, 4, 0, 16, 0],
        );
        push_chunk(&mut bytes, *b"note", b"odd");
        push_chunk(&mut bytes, *b"data", b"AAAABBBBCCCC");
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    #[test]
    fn wave_from_guest_memory_is_editable_and_independent_of_its_owner() {
        let call: unsafe extern "win64" fn(u32, HANDLE, *mut usize) -> HRESULT =
            AVIMakeStreamFromClipboard;
        assert_eq!(
            crate::lookup("avifil32.dll", "AVIMakeStreamFromClipboard"),
            Some(call as *const ())
        );
        let bytes = wave();
        unsafe {
            let mut output = [0xaau8; 10];
            let out = output.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(call(CF_WAVE, null_mut(), out), AVIERR_BADHANDLE);
            assert_eq!(out.read_unaligned(), 0);
            for cf in [CF_WAVE, CF_RIFF] {
                let memory = GlobalAlloc(2, bytes.len() + 4);
                assert!(!memory.is_null());
                let data = GlobalLock(memory).cast::<u8>();
                assert!(!data.is_null());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                assert_eq!(call(1, memory, out), AVIERR_UNSUPPORTED);
                assert_eq!(call(cf, memory, null_mut()), AVIERR_BADHANDLE);
                assert_eq!(call(cf, memory, out), S_OK);
                let h = out.read_unaligned();
                assert_eq!((output[0], output[9]), (0xaa, 0xaa));
                assert_eq!(GlobalFlags(memory) & 0xff, 1);
                data.add(4).cast::<u32>().write_unaligned(u32::MAX);
                assert_eq!(call(cf, memory, out), AVIERR_BADFORMAT);
                assert_eq!(out.read_unaligned(), 0);
                assert_eq!(GlobalFlags(memory) & 0xff, 1);
                GlobalUnlock(memory);
                assert!(GlobalFree(memory).is_null());
                assert_eq!(AVIStreamLength(h), 3);
                let mut len = 16;
                let mut fmt = [0; 16];
                assert_eq!(AVIStreamReadFormat(h, 0, fmt.as_mut_ptr(), &mut len), S_OK);
                assert_eq!(&fmt, &bytes[32..48]);
                let mut buf = [0; 8];
                assert_eq!(
                    AVIStreamReadData(h, u32::from_le_bytes(*b"note"), buf.as_mut_ptr(), &mut len),
                    S_OK
                );
                assert_eq!(&buf[..3], b"odd");
                let (mut first, mut count) = (1, 1);
                assert_eq!(EditStreamCut(h, &mut first, &mut count, null_mut()), S_OK);
                assert_eq!(
                    AVIStreamRead(h, 0, 2, buf.as_mut_ptr(), 8, null_mut(), null_mut()),
                    S_OK
                );
                assert_eq!(&buf, b"AAAACCCC");
                assert_eq!(AVIStreamRelease(h), 0);
            }
        }
    }

    #[test]
    fn wave_rejects_partial_frames_inconsistent_clocks_and_truncated_chunks() {
        for (offset, value) in [(44, 0), (36, 0x44), (46, 8)] {
            let mut bytes = wave();
            bytes[offset] = value;
            assert_eq!(parse(bytes).unwrap_err(), AVIERR_BADFORMAT);
        }
        let mut bytes = wave();
        bytes[64..68].copy_from_slice(&11u32.to_le_bytes());
        assert_eq!(parse(bytes).unwrap_err(), AVIERR_BADFORMAT);
        for end in 0..wave().len() {
            assert_eq!(parse(wave()[..end].to_vec()).unwrap_err(), AVIERR_BADFORMAT);
        }
    }

    #[test]
    fn wave_file_clock_chunk_padding_metadata_and_save_handler_roundtrip() {
        let root = std::env::temp_dir().join(format!("win32_avi_wave_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\WaveTest", &root);
        let path = crate::strings::to_wide_z(r"V:\WaveTest\sample.WaV");
        let copy = b"V:\\WaveTest\\copy.bin\0";
        let pcm = [1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x40, 0x1f, 0, 0, 1, 0, 8, 0];
        let marker = u32::from_le_bytes(*b"mark");
        let mut fields = [0u8; 141];
        let (mut file, mut stream, mut other) = (0, 0, 0);
        let null = std::ptr::null();
        unsafe {
            let input = fields.as_mut_ptr().add(1);
            assert_eq!(
                AVIFileOpenW(&mut file, path.as_ptr(), OF_CREATE, null),
                S_OK
            );
            input.cast::<u32>().write_unaligned(FCC_VIDS);
            assert_eq!(
                AVIFileCreateStreamA(file, &mut stream, input),
                AVIERR_UNSUPPORTED
            );
            input.cast::<u32>().write_unaligned(FCC_AUDS);
            assert_eq!(AVIFileCreateStreamA(file, &mut stream, input), S_OK);
            assert_eq!(
                AVIFileCreateStreamA(file, &mut other, input),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(
                AVIStreamSetFormat(stream, 1, pcm.as_ptr(), 16),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(AVIStreamSetFormat(stream, 0, pcm.as_ptr(), 16), S_OK);
            assert_eq!(AVIStreamWriteData(stream, marker, b"odd".as_ptr(), 3), S_OK);
            assert_eq!(
                AVIFileWriteData(file, u32::from_le_bytes(*b"data"), b"X".as_ptr(), 1),
                AVIERR_UNSUPPORTED
            );
            let mut size = 4;
            let mut mark = [0xaa; 4];
            assert_eq!(
                AVIFileReadData(file, marker, mark.as_mut_ptr(), &mut size),
                S_OK
            );
            assert_eq!(&mark, b"odd\xaa");
            for bytes in [b"1".as_slice(), b"2345".as_slice()] {
                let n = bytes.len() as i32;
                assert_eq!(
                    AVIStreamWrite(stream, -1, n, bytes.as_ptr(), n, 0, null_mut(), null_mut()),
                    S_OK
                );
            }
            assert_eq!(AVIFileEndRecord(file), S_OK);
            assert_eq!(AVIFileInfoA(file, input, 108), S_OK);
            assert_eq!(input.cast::<u32>().read_unaligned(), 8000);
            assert_eq!(input.add(16).cast::<u32>().read_unaligned(), 5);
            assert_eq!(&fields[45..54], b"Waveform\0");
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(AVIFileRelease(file), 0);
            let bytes = std::fs::read(root.join("sample.WaV")).unwrap();
            assert_eq!(&bytes[8..12], b"WAVE");
            assert_eq!(&bytes[36..50], b"data\x05\0\0\x0012345\0");
            assert_eq!(&bytes[50..], b"mark\x03\0\0\0odd\0");
            assert_eq!(
                AVIStreamOpenFromFileW(&mut stream, path.as_ptr(), FCC_AUDS, 0, 0, null),
                S_OK
            );
            assert_eq!(AVIStreamFindSample(stream, 2, 0x2000), 46);
            assert_eq!(AVIStreamFindSample(stream, 1, 0x4000), -1);
            assert_eq!(AVIStreamFindSample(stream, 2, 0x1000), 1);
            assert_eq!(AVIStreamFindSample(stream, 2, 0x40 | 1), -1);
            assert_eq!(AVIStreamFindSample(stream, 2, 0x40 | 4), 0);
            size = 4;
            assert_eq!(
                AVIStreamReadData(stream, marker, mark.as_mut_ptr(), &mut size),
                S_OK
            );
            assert_eq!(size, 3);
            let mut clsid = [0xaau8; 17];
            clsid[1..].copy_from_slice(&CLSID_WAV_FILE.to_bytes());
            let clsid = clsid.as_ptr().add(1);
            let mut edit = 0;
            assert_eq!(CreateEditableStream(&mut edit, stream), S_OK);
            let (mut first, mut count) = (1, 2);
            assert_eq!(
                EditStreamCut(edit, &mut first, &mut count, null_mut()),
                S_OK
            );
            assert_eq!(AVISaveVA(copy.as_ptr(), clsid, 0, 1, &edit, &null), S_OK);
            let out = std::fs::read(root.join("copy.bin")).unwrap();
            assert_eq!(&out[44..48], b"145\0");
            assert_eq!(&out[48..], b"mark\x03\0\0\0odd\0");
            assert_eq!(
                AVISaveVA(
                    copy.as_ptr(),
                    clsid,
                    0,
                    2,
                    [stream, edit].as_ptr(),
                    [null, null].as_ptr()
                ),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(std::fs::read(root.join("copy.bin")).unwrap(), out);
            assert_eq!(
                AVIStreamOpenFromFileA(&mut other, copy.as_ptr(), FCC_AUDS, 0, 0, clsid),
                S_OK
            );
            assert_eq!(AVIStreamLength(other), 3);
            assert_eq!(AVIStreamRelease(other), 0);
            assert_eq!(AVIStreamRelease(edit), 0);
            assert_eq!(AVIStreamRelease(stream), 0);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sharing_follows_streams_and_hard_links_and_precedes_destructive_opens() {
        let root = std::env::temp_dir().join(format!("win32_avi_share_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviShare", &root);
        let source = r"V:\AviShare\source.wav";
        let alias = r"V:\AviShare\alias.wav";
        let bytes = wave();
        let original = root.join("source.wav");
        std::fs::write(&original, &bytes).unwrap();
        std::fs::hard_link(&original, root.join("alias.wav")).unwrap();
        let descriptor = std::fs::File::open(&original).unwrap();
        let null = std::ptr::null();
        let file = open_avi_file(source, 0x20, null).unwrap(); // OF_SHARE_DENY_WRITE
        let mut stream = 0;
        unsafe {
            assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), S_OK);
            assert_eq!(AVIFileRelease(file), 0);
            let other = open_avi_file(alias, 0x40, null).unwrap(); // OF_SHARE_DENY_NONE
            assert_eq!(AVIFileRelease(other), 0);
            for mode in [OF_CREATE, OF_READWRITE, 0x10, 0x30] {
                assert_eq!(open_avi_file(alias, mode, null), Err(AVIERR_FILEOPEN));
            }
            assert_eq!(
                AVISaveVA(
                    b"V:\\AviShare\\alias.wav\0".as_ptr(),
                    null,
                    0,
                    1,
                    &stream,
                    &null
                ),
                AVIERR_FILEOPEN
            );
            assert_eq!(std::fs::read(&original).unwrap(), bytes);
            assert_eq!(AVIStreamRelease(stream), 0);
            let exclusive =
                crate::kernel32::file::reserve_file_share(descriptor.as_fd(), 0x8000_0000, 0)
                    .unwrap();
            assert_eq!(open_avi_file(alias, OF_CREATE, null), Err(AVIERR_FILEOPEN));
            assert_eq!(std::fs::read(&original).unwrap(), bytes);
            drop(exclusive);
            let file = open_avi_file(alias, OF_READWRITE | 0x10, null).unwrap();
            assert_eq!(open_avi_file(source, 0, null), Err(AVIERR_FILEOPEN));
            assert_eq!(AVIFileRelease(file), 0);
            assert_eq!(
                open_avi_file(alias, OF_CREATE | 0x200, null),
                Err(AVIERR_BADFLAGS)
            );
            assert_eq!(std::fs::read(&original).unwrap(), bytes);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overwrite_and_delete_wave_blocks_keep_complete_frames_and_refresh_physical_offsets() {
        let root = std::env::temp_dir().join(format!("win32_avi_blocks_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviBlocks", &root);
        let path = r"V:\AviBlocks\overwrite.wav";
        let disk = root.join("overwrite.wav");
        let mut input = wave();
        push_chunk(&mut input, *b"fact", &[3, 0, 0, 0, 7]);
        let length = (input.len() - 8) as u32;
        input[4..8].copy_from_slice(&length.to_le_bytes());
        std::fs::write(&disk, &input).unwrap();
        let mut stream = 0;
        let file = open_avi_file(path, OF_READWRITE, std::ptr::null()).unwrap();
        let mut buf = [0xccu8; 20];
        let (mut bytes, mut frames) = (0, 0);
        unsafe {
            assert_eq!(AVIFileGetStream(file, &mut stream, FCC_AUDS, 0), S_OK);
            assert_eq!(AVIStreamFindSample(stream, 1, 0x2000), 72);
            assert_eq!(
                AVIStreamRead(stream, 0, 3, buf.as_mut_ptr(), 7, &mut bytes, &mut frames),
                S_OK
            );
            assert_eq!((bytes, frames), (4, 1));
            assert_eq!(&buf[..5], b"AAAA\xcc");
            assert_eq!(
                AVIStreamWrite(
                    stream,
                    1,
                    1,
                    b"dddd".as_ptr(),
                    4,
                    0,
                    &mut frames,
                    &mut bytes
                ),
                S_OK
            );
            assert_eq!((bytes, frames), (4, 1));
            assert_eq!(
                AVIStreamWrite(
                    stream,
                    2,
                    2,
                    b"eeeeffff".as_ptr(),
                    8,
                    0,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                AVIStreamRead(stream, 0, 4, buf.as_mut_ptr(), 20, &mut bytes, &mut frames),
                S_OK
            );
            assert_eq!(&buf[..16], b"AAAAddddeeeeffff");
            assert_eq!(
                AVIStreamRead(stream, 0, 4, buf.as_mut_ptr(), 3, &mut bytes, &mut frames),
                AVIERR_BUFFERTOOSMALL
            );
            assert_eq!((bytes, frames), (0, 0));
            assert_eq!(
                AVIStreamWrite(
                    stream,
                    6,
                    1,
                    b"xxxx".as_ptr(),
                    4,
                    0,
                    &mut frames,
                    &mut bytes
                ),
                AVIERR_UNSUPPORTED
            );
            assert_eq!((bytes, frames), (0, 0));
            let delete = |at, len| {
                crate::com::com_call_slot_raw(stream as *mut c_void, 10, &[at, len]).unwrap() as i32
            };
            assert_eq!(delete(1, 1), S_OK);
            assert_eq!(delete(5, 4), S_OK);
            assert_eq!(AVIStreamLength(stream), 3);
            assert_eq!(AVIFileEndRecord(file), S_OK);
            assert_eq!(AVIStreamFindSample(stream, 1, 0x2000), 62);
            assert_eq!(delete(2, 8), S_OK);
            assert_eq!(AVIStreamLength(stream), 2);
            let cue = [0u8; 4];
            assert_eq!(
                AVIStreamWriteData(stream, u32::from_le_bytes(*b"cue "), cue.as_ptr(), 4),
                S_OK
            );
            assert_eq!(delete(0, 1), AVIERR_UNSUPPORTED);
            assert_eq!(AVIStreamLength(stream), 2);
            let mut edit = 0;
            assert_eq!(CreateEditableStream(&mut edit, stream), S_OK);
            let (mut at, mut len) = (0, 1);
            assert_eq!(
                EditStreamCut(edit, &mut at, &mut len, null_mut()),
                AVIERR_UNSUPPORTED
            );
            assert_eq!(AVIStreamLength(edit), 2);
            assert_eq!(AVIStreamRelease(edit), 0);
            assert_eq!(AVIStreamRelease(stream), 0);
            assert_eq!(AVIFileRelease(file), 0);
            let (header, chunk) = parse(std::fs::read(&disk).unwrap()).unwrap();
            assert_eq!(chunk.data.as_slice(), b"AAAAeeee");
            assert_eq!(header.dw_length, 2);
            assert_eq!(fact(&header, &[]).unwrap(), &[2, 0, 0, 0, 7]);
            let file = open_avi_file(path, 0, std::ptr::null()).unwrap();
            let mut read_only = 0;
            assert_eq!(AVIFileGetStream(file, &mut read_only, FCC_AUDS, 0), S_OK);
            assert_eq!(
                crate::com::com_call_slot_raw(read_only as *mut c_void, 10, &[0, 1]).unwrap()
                    as i32,
                AVIERR_READONLY
            );
            assert_eq!(AVIStreamRelease(read_only), 0);
            assert_eq!(AVIFileRelease(file), 0);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wave_float_and_extensible_require_consistent_sample_clocks_and_fact_counts() {
        let (mut stream, mut chunk) = parse(wave()).unwrap();
        let mut format = vec![
            3, 0, 1, 0, 0x40, 0x1f, 0, 0, 0, 0x7d, 0, 0, 4, 0, 32, 0, 0, 0,
        ];
        assert_eq!(clock(&format), Ok((32000, 4)));
        format[0..2].copy_from_slice(&0xfffeu16.to_le_bytes());
        format[16] = 22;
        format.extend_from_slice(&[32, 0, 4, 0, 0, 0]);
        format.extend_from_slice(&guid("00000003-0000-0010-8000-00aa00389b71").to_bytes());
        assert_eq!(clock(&format), Ok((32000, 4)));
        format[24] = 50;
        assert_eq!(clock(&format), Err(AVIERR_UNSUPPORTED));
        format[24] = 3;
        stream.format = format;
        stream.extra.push(metadata::Extra {
            id: *b"fact",
            payload: 99u32.to_le_bytes().into(),
        });
        stream.dw_length = 2;
        stream.byte_length = 8;
        chunk.data = Arc::new(vec![0; 8]);
        let bytes = serialize(&[stream], &[chunk], &[]).unwrap();
        let (s, c) = parse(bytes).unwrap();
        assert_eq!(c.payload_offset, Some(80));
        assert_eq!(s.dw_length, 2);
        let fact = s.extra.iter().find(|e| e.id == *b"fact").unwrap();
        assert_eq!(fact.payload, 2u32.to_le_bytes());
    }
}
