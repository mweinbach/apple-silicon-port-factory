use super::*;

// Original 16x16 IV50 intra picture with no coded residuals. The GOP
// selects one luma and one chroma band, each with a single tile. The three
// final five-byte groups are identical band headers and zero CBP masks.
// Reference bit layout: FFmpeg libavcodec/indeo5.c and ivi.c, frame,
// GOP, band and macroblock readers. The expected Y, U and V are all 128.
const FRAME: [u8; 29] = [
    0x1f, 0, 0, 0x78, 8, 0, 1, 0, 3, 0, 0, 0, 0, 0, 0, 2, 14, 0, 0, 0, 2, 14, 0, 0, 0, 2, 14, 0, 0,
];

#[test]
fn iv50_decode_into_all_layouts() {
    unsafe {
        // The decoder is optional on machines without the versioned SDK.
        let Some(ff) = crate::misc::mediadecoders::ffmpeg::ffmpeg() else {
            return;
        };
        if ff.swscale.is_none() || !ff.has_decoder(112) {
            return;
        }
        let mut decoder = Decoder::new(Dimensions {
            width: 32,
            height: 16,
        })
        .unwrap();
        let size = decoder.submit(&FRAME, Some(1234)).unwrap().unwrap();
        assert_eq!(
            size,
            Dimensions {
                width: 16,
                height: 16
            }
        );
        for kind in OUTPUTS {
            let layout = Layout::new(size, kind, None).unwrap();
            let data = decoder.render(layout).unwrap();
            assert_eq!(data.len(), layout.bytes as usize);
            if OUTPUTS[..4].contains(&kind) {
                assert!(data.iter().all(|&byte| byte == 128), "{kind:?}");
            } else {
                assert!(data.iter().any(|&byte| byte != 0), "{kind:?}");
            }
        }
        decoder.consume();
        assert_eq!(decoder.submit(&[], None), Err(E_INVALIDARG));
        assert!(decoder.submit(&[0; 20], None).is_err());
    }
}

#[test]
fn iv50_retry_format_change_and_timestamps() {
    unsafe {
        let Some(ff) = crate::misc::mediadecoders::ffmpeg::ffmpeg() else {
            return;
        };
        if ff.swscale.is_none() || !ff.has_decoder(112) {
            return;
        }
        let mut ptr = null_mut();
        assert_eq!(create(&mut ptr), S_OK);
        let transform = ComPtr::from_raw(ptr).unwrap();
        let t = transform.as_ptr().cast();
        let mut mt = null_mut();
        assert_eq!(negotiation::available_input(t, 0, 0, &mut mt), S_OK);
        let in_type = ComPtr::from_raw(mt).unwrap();
        let provisional = (32u64 << 32) | 16;
        assert_eq!(
            mf_attr_set_u64(in_type.as_ptr(), &MF_MT_FRAME_SIZE, provisional),
            S_OK
        );
        assert_eq!(negotiation::set_input(t, 0, mt, 0), S_OK);
        assert_eq!(negotiation::available_output(t, 0, 0, &mut mt), S_OK);
        let first = ComPtr::from_raw(mt).unwrap();
        assert_eq!(negotiation::set_output(t, 0, first.as_ptr(), 0), S_OK);
        let mut src = null_mut();
        assert_eq!(
            write_mf_sample(&mut src, &FRAME, Some(1654321), Some(222222)),
            S_OK
        );
        let src = ComPtr::from_raw(src).unwrap();
        assert_eq!(input(t, 0, src.as_ptr(), 0), S_OK);
        assert_eq!(input(t, 0, src.as_ptr(), 0), MF_E_NOTACCEPTING);
        let mut small = null_mut();
        assert_eq!(write_mf_sample(&mut small, &[0x54; 8], None, None), S_OK);
        let small = ComPtr::from_raw(small).unwrap();
        let mut result: MftOutputDataBuffer = std::mem::zeroed();
        result.p_sample = small.as_ptr();
        let mut status = u32::MAX;
        assert_eq!(
            output(t, 0, 1, &mut result, &mut status),
            MF_E_TRANSFORM_STREAM_CHANGE
        );
        assert_eq!(result.dw_status, 0x100);
        assert_eq!(
            negotiation::set_output(t, 0, first.as_ptr(), 0),
            MF_E_INVALIDMEDIATYPE
        );
        assert_eq!(negotiation::available_output(t, 0, 0, &mut mt), S_OK);
        let replacement = ComPtr::from_raw(mt).unwrap();
        assert_eq!(
            mf_attr_get_u64(mt, &MF_MT_FRAME_SIZE),
            Some((16u64 << 32) | 16)
        );
        assert_eq!(negotiation::set_output(t, 0, replacement.as_ptr(), 0), S_OK);
        assert_eq!(output(t, 0, 1, &mut result, &mut status), E_INVALIDARG);
        assert_eq!(read_mf_sample(small.as_ptr()).unwrap().0, [0x54; 8]);
        let mut dest = null_mut();
        assert_eq!(write_mf_sample(&mut dest, &[0xab; 384], None, None), S_OK);
        let dest = ComPtr::from_raw(dest).unwrap();
        result.p_sample = dest.as_ptr();
        assert_eq!(output(t, 0, 1, &mut result, &mut status), S_OK);
        assert_eq!(status, 0);
        assert_eq!(result.dw_status, 0);
        assert_eq!(
            read_mf_sample(dest.as_ptr()),
            Some((vec![128; 384], Some(1654321), Some(222222)))
        );
        assert_eq!(
            output(t, 0, 1, &mut result, &mut status),
            MF_E_TRANSFORM_NEED_MORE_INPUT
        );
        assert_eq!(message(t, MFT_MESSAGE_COMMAND_DRAIN, 0), S_OK);
        assert_eq!(input(t, 0, src.as_ptr(), 0), MF_E_NOTACCEPTING);
        assert_eq!(message(t, MFT_MESSAGE_COMMAND_FLUSH, 0), S_OK);
        assert_eq!(input(t, 0, src.as_ptr(), 0), S_OK);
    }
}

#[test]
fn layout_bounds_and_plane_order() {
    let size = Dimensions {
        width: 16,
        height: 16,
    };
    assert!(Layout::new(size, MF_VIDEO_FORMAT_YV12, Some(-16)).is_err());
    assert!(Layout::new(size, MF_VIDEO_FORMAT_RGB24, Some(-47)).is_err());
    assert!(Layout::new(size, MF_VIDEO_FORMAT_NV12, Some(i32::MAX)).is_err());
    assert!(Layout::new(size, MF_VIDEO_FORMAT_NV11, Some(18)).is_err());
    assert_eq!(
        Layout::new(size, MF_VIDEO_FORMAT_RGB24, Some(-52))
            .unwrap()
            .bytes,
        832
    );
    assert!(Dimensions::new(128).is_err());
    assert!(Dimensions::new(u64::MAX).is_err());
    let Some(ff) = crate::misc::mediadecoders::ffmpeg::ffmpeg() else {
        return;
    };
    let Some(sws) = ff.swscale.as_ref() else {
        return;
    };
    let mut y = [0u8; 320];
    for i in 0..16 {
        y[i * 16..(i + 1) * 16].fill(16 + i as u8 * 12);
    }
    let u = [64u8; 128];
    let v = [172u8; 128];
    let mut planes = [std::ptr::null(); 8];
    planes[..3].copy_from_slice(&[y.as_ptr(), u.as_ptr(), v.as_ptr()]);
    let lines = [16, 8, 8, 0, 0, 0, 0, 0];
    let render = |kind, stride| unsafe {
        Layout::new(size, kind, Some(stride))
            .unwrap()
            .convert(sws, 0, planes, lines)
            .unwrap()
    };
    let data = render(MF_VIDEO_FORMAT_YV12, 20);
    assert_eq!(&data[320..328], &[172; 8]);
    assert_eq!(&data[400..408], &[64; 8]);
    for kind in [MF_VIDEO_FORMAT_NV11, MF_VIDEO_FORMAT_NV12] {
        let data = render(kind, 20);
        assert_eq!(&data[320..324], &[64, 172, 64, 172]);
    }
    let rgb = render(MF_VIDEO_FORMAT_RGB24, 52);
    let bottom_up = render(MF_VIDEO_FORMAT_RGB24, -52);
    assert_ne!(rgb, bottom_up);
    for row in 0..16 {
        assert_eq!(&rgb[row * 52..][..48], &bottom_up[(15 - row) * 52..][..48]);
    }
}
