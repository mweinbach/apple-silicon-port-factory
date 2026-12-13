//! Windows SDK mfapi.h / mfobjects.h, MFStandardVideoFormat.
//! Use the active 704-pixel aperture from the MF picture aspect ratio
//! guidance for SD, and square pixels for HD. The standard describes the
//! picture and timing, not a required decoder or surface pixel format.
//! These are conventional 4:3 SD and 16:9 HD broadcast defaults.
use super::representations::VideoFormat;
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

pub unsafe extern "win64" fn MFInitVideoFormat(format: *mut u8, standard: i32) -> HRESULT {
    const PROGRESSIVE: u32 = 2;
    const TOP_FIRST: u32 = 3;
    const BOTTOM_FIRST: u32 = 4;
    const NTSC: [u32; 2] = [30_000, 1001];
    const PAL: [u32; 2] = [25, 1];
    if format.is_null() {
        return E_INVALIDARG;
    }
    let size = std::mem::size_of::<VideoFormat>();
    if crate::kernel32::memory::inaccessible(format as usize, size, true).is_some() {
        return E_POINTER;
    }

    let (width, height, fps, interlace) = match standard {
        1 | 3 => (720, 480, NTSC, TOP_FIRST),          // NTSC, DVD NTSC
        2 | 4 => (720, 576, PAL, TOP_FIRST),           // PAL, DVD PAL
        5 => (720, 576, PAL, BOTTOM_FIRST),            // DV PAL
        6 => (720, 480, NTSC, BOTTOM_FIRST),           // DV NTSC
        7 => (704, 480, NTSC, TOP_FIRST),              // ATSC SD
        8 => (1920, 1080, NTSC, TOP_FIRST),            // ATSC HD 1080i
        9 => (1280, 720, [60_000, 1001], PROGRESSIVE), // ATSC HD 720p
        _ => return E_INVALIDARG,
    };
    // SD primaries are SMPTE 170M / BT.470 B,G with a BT.601 matrix.
    // HDTV uses BT.709 throughout. MFOffset stores the fraction first.
    let (aspect, primaries, matrix) = match height {
        480 => ([10, 11], 5, 2),
        576 => ([12, 11], 4, 2),
        _ => ([1, 1], 2, 1),
    };
    let area = if width == 720 {
        [8 << 16, 0, 704, height]
    } else {
        [0, 0, width, height]
    };
    let chroma = match standard {
        1 | 2 => 0, // Analog
        5 => 6,     // DV PAL
        6 => 7,     // co-sited
        _ => 5,     // MPEG-2
    };
    format.cast::<VideoFormat>().write_unaligned(VideoFormat {
        size: size as u32,
        width,
        height,
        fps,
        interlace,
        aspect,
        chroma,
        transfer: 5, // BT.709
        primaries,
        matrix,
        nominal_range: 2, // studio swing (16 to 235)
        geometric: area,
        minimum: area,
        ..VideoFormat::default()
    });
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::mfplat::{
        format_helpers::MF_MT_FRAME_SIZE, MFCreateMediaType, MFInitMediaTypeFromMFVideoFormat,
    };

    #[test]
    fn standard_pictures_initialize_native_media_types() {
        let mut buf = [0xccu8; 178];
        unsafe {
            let out = buf.as_mut_ptr().add(1);
            let cases = [
                (720, 480, 3),
                (720, 576, 3),
                (720, 480, 3),
                (720, 576, 3),
                (720, 576, 4),
                (720, 480, 4),
                (704, 480, 3),
                (1920, 1080, 3),
                (1280, 720, 2),
            ];
            for (i, (width, height, interlace)) in cases.into_iter().enumerate() {
                assert_eq!(MFInitVideoFormat(out, i as i32 + 1), S_OK);
                let f = out.cast::<VideoFormat>().read_unaligned();
                assert_eq!(f.size, 176);
                assert_eq!((f.width, f.height, f.interlace), (width, height, interlace));
                assert_eq!((buf[0], buf[177]), (0xcc, 0xcc));
                let [num, den] = f.aspect;
                let (x, y) = if height <= 576 { (4, 3) } else { (16, 9) };
                assert_eq!(num * f.geometric[2] * y, den * f.geometric[3] * x);
                let mut mt = std::ptr::null_mut();
                assert_eq!(MFCreateMediaType(&mut mt), S_OK);
                assert_eq!(MFInitMediaTypeFromMFVideoFormat(mt, out, f.size), S_OK);
                let mut size = 0u64;
                assert_eq!(
                    com_call_slot(
                        mt,
                        8,
                        &MF_MT_FRAME_SIZE as *const _ as _,
                        &mut size as *mut _ as _,
                        0
                    ),
                    S_OK
                );
                assert_eq!(size, (u64::from(width) << 32) | u64::from(height));
                com_call_release(mt);
            }
        }
    }

    #[test]
    fn invalid_standard_preserves_output() {
        let mut buf = [0xcau8; 176];
        unsafe {
            for value in [i32::MIN, -1, 0, 10, i32::MAX] {
                assert_eq!(MFInitVideoFormat(buf.as_mut_ptr(), value), E_INVALIDARG);
                assert_eq!(buf, [0xca; 176]);
            }
            assert_eq!(MFInitVideoFormat(std::ptr::null_mut(), 1), E_INVALIDARG);
        }
    }
}
