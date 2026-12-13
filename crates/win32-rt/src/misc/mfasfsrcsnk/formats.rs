//! Marshal the real WAVEFORMATEX and BITMAPINFOHEADER payloads for ASF
//! Stream Properties Objects. ASF Specification 01.20.05, sections 8.1/8.2.

use super::*;
use crate::com::ComPtr;
use crate::misc::mferror::{
    MF_E_ASF_INVALIDDATA, MF_E_ASF_UNSUPPORTED_STREAM_TYPE, MF_E_INVALIDREQUEST,
    MF_E_UNSUPPORTED_REPRESENTATION,
};
use crate::misc::mfplat::{
    MFCreateWaveFormatExFromMFMediaType, MFInitAMMediaTypeFromMFMediaType,
    MFInitMediaTypeFromVideoInfoHeader,
};
use crate::misc::ole32::CoTaskMemFree;
use std::ptr::{addr_of_mut, null_mut};

type Hr<T> = Result<T, HRESULT>;
const VIDEO_INFO: Guid = guid("05589f80-c356-11ce-bf01-00aa0055595a");

pub(super) unsafe fn media(profile: *mut c_void, writing: bool) -> Hr<Vec<(u16, ComPtr)>> {
    let mut count = 0u32;
    check_hr(com_call_slot(profile, 33, addr_of_mut!(count) as u64, 0, 0))?;
    if count > 127 || count == 0 {
        return Err(MF_E_INVALIDREQUEST);
    }
    let mut seen = 0u128;
    let mut result = Vec::with_capacity(count as usize);
    for i in 0..count {
        let mut number = 0u16;
        let config = receive_com(|out| {
            com_call_slot(
                profile,
                34,
                u64::from(i),
                addr_of_mut!(number) as u64,
                out as u64,
            )
        })?;
        if !(1..=127).contains(&number) || seen & (1u128 << number) != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        seen |= 1u128 << number;
        if writing {
            let mut n = 0u16;
            check_hr(com_call_slot(
                config.as_ptr(),
                38,
                addr_of_mut!(n) as u64,
                0,
                0,
            ))?;
            if n != 0 {
                log::warn!("ASF writer: {n} payload extensions requested on stream {number}");
                return Err(MF_E_UNSUPPORTED_REPRESENTATION);
            }
        }
        let mt = receive_com(|out| com_call_slot(config.as_ptr(), 36, out as u64, 0, 0))?;
        result.push((number, mt));
    }
    Ok(result)
}

pub(super) unsafe fn spec(number: u16, mt: *mut c_void) -> Hr<header::Stream> {
    match media_type_get_guid(mt, &MF_MT_MAJOR_TYPE) {
        Some(t) if t == MF_MEDIA_TYPE_AUDIO => {
            let mut size = 0u32;
            let mut p = null_mut();
            check_hr(MFCreateWaveFormatExFromMFMediaType(
                mt, &mut p, &mut size, 0,
            ))?;
            if p.is_null() {
                return Err(E_FAIL);
            }
            let data = std::slice::from_raw_parts(p, size as usize).to_vec();
            CoTaskMemFree(p.cast());
            if data.len() < 18 {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            let word = |i| u16::from_le_bytes([data[i], data[i + 1]]);
            let dword = |i| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            if word(0) == 0
                || word(2) == 0
                || dword(4) == 0
                || word(12) == 0
                || word(16) as usize + 18 != data.len()
            {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            if matches!(word(0), 1 | 3)
                && (word(14) == 0
                    || word(14) % 8 != 0
                    || word(2).checked_mul(word(14) / 8) != Some(word(12))
                    || dword(4).checked_mul(u32::from(word(12))) != Some(dword(8)))
            {
                return Err(MF_E_INVALIDMEDIATYPE);
            }
            let bitrate = dword(8).checked_mul(8).ok_or(MF_E_INVALIDMEDIATYPE)?;
            Ok(header::Stream {
                number,
                kind: ASF_AUDIO_MEDIA,
                data,
                bitrate,
            })
        }
        Some(t) if t == MF_MEDIA_TYPE_VIDEO => {
            let mut am = [0u8; 88];
            check_hr(MFInitAMMediaTypeFromMFMediaType(
                mt,
                &VIDEO_INFO,
                am.as_mut_ptr(),
            ))?;
            let p = am.as_ptr().add(80).cast::<*mut u8>().read_unaligned();
            let size = am.as_ptr().add(72).cast::<u32>().read_unaligned() as usize;
            if p.is_null() {
                return Err(E_FAIL);
            }
            let result = video_spec(number, std::slice::from_raw_parts(p, size));
            CoTaskMemFree(p.cast());
            result
        }
        _ => {
            log::warn!("ASF writer: stream {number} requires an unsupported media type");
            Err(MF_E_ASF_UNSUPPORTED_STREAM_TYPE)
        }
    }
}

fn video_spec(number: u16, vih: &[u8]) -> Hr<header::Stream> {
    let bitmap = vih.get(48..).ok_or(MF_E_INVALIDMEDIATYPE)?;
    if bitmap.len() < 40 || bitmap.len() > u16::MAX as usize {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let width = i32::from_le_bytes(bitmap[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(bitmap[8..12].try_into().unwrap());
    if width <= 0 || height == 0 || height == i32::MIN {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let bitrate = u32::from_le_bytes(vih[32..36].try_into().unwrap());
    let mut data = Vec::with_capacity(11 + bitmap.len());
    data.extend_from_slice(&width.to_le_bytes());
    data.extend_from_slice(&height.unsigned_abs().to_le_bytes());
    data.push(2);
    data.extend_from_slice(&(bitmap.len() as u16).to_le_bytes());
    data.extend_from_slice(bitmap);
    Ok(header::Stream {
        number,
        kind: ASF_VIDEO_MEDIA,
        data,
        bitrate,
    })
}

pub(super) unsafe fn init_video(mt: *mut c_void, data: &[u8]) -> Hr<()> {
    if data.len() < 51 {
        return Err(MF_E_ASF_INVALIDDATA);
    }
    let size = u16::from_le_bytes([data[9], data[10]]) as usize;
    let bitmap = data
        .get(11..11 + size)
        .filter(|v| v.len() >= 40)
        .ok_or(MF_E_ASF_INVALIDDATA)?;
    let mut vih = vec![0; 48];
    vih.extend_from_slice(bitmap);
    check_hr(MFInitMediaTypeFromVideoInfoHeader(
        mt,
        vih.as_ptr(),
        vih.len() as u32,
        std::ptr::null(),
    ))
}

pub(super) unsafe fn header_from_profile(
    profile: *mut c_void,
    id: Guid,
    packet_size: u32,
    stats: header::Stats,
) -> Hr<(Vec<u8>, [u8; header::DATA_HEADER])> {
    let mut streams = Vec::new();
    for (number, mt) in media(profile, true)? {
        streams.push(spec(number, mt.as_ptr())?);
    }
    let mut header = header::Header::new(id, &streams, packet_size)?;
    let data = header.finish(stats, false)?;
    Ok((header.bytes, data))
}
