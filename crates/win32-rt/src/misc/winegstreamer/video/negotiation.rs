//! IV50 media type negotiation. Hold an owning reference while returning
//! the current type. Guest AddRef and Release always run outside the lock.
use super::*;

const MF_MT_PALETTE: Guid = guid("6d283f42-9846-4410-afd9-654d503b1a54");

unsafe fn subtype(media: Object) -> Result<Guid, HRESULT> {
    let major = mf_attr_get_guid(media, &MF_MT_MAJOR_TYPE).ok_or(E_INVALIDARG)?;
    if major != MF_MEDIA_TYPE_VIDEO {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    mf_attr_get_guid(media, &MF_MT_SUBTYPE).ok_or(E_INVALIDARG)
}
fn checked_ratio(value: Option<u64>, fallback: u64) -> u64 {
    value
        .filter(|v| v >> 32 != 0 && (*v as u32) != 0)
        .unwrap_or(fallback)
}
pub(super) unsafe extern "win64" fn available_input(
    _: This,
    id: u32,
    index: u32,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    MFCreateVideoMediaTypeFromSubtype(&IV50, out)
}

unsafe fn set_blob(media: Object, key: &Guid, bytes: &[u8]) -> HRESULT {
    com_call_slot(
        media,
        26,
        key as *const Guid as u64,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    )
}

unsafe fn output_media(layout: Layout, rate: u64, aspect: u64) -> Result<ComPtr, HRESULT> {
    let mut ptr = null_mut();
    let hr = MFCreateVideoMediaTypeFromSubtype(&layout.kind, &mut ptr);
    if hr < 0 {
        return Err(hr);
    }
    let media = ComPtr::from_raw(ptr).ok_or(E_OUTOFMEMORY)?;
    for (key, value) in [
        (MF_MT_FRAME_SIZE, layout.size.packed()),
        (MF_MT_FRAME_RATE, rate),
        (MF_MT_PIXEL_ASPECT_RATIO, aspect),
    ] {
        let hr = mf_attr_set_u64(ptr, &key, value);
        if hr < 0 {
            return Err(hr);
        }
    }
    for (key, value) in [
        (MF_MT_SAMPLE_SIZE, layout.bytes),
        (MF_MT_DEFAULT_STRIDE, layout.stride as u32),
        (MF_MT_VIDEO_NOMINAL_RANGE, 2),
        (MF_MT_INTERLACE_MODE, 7),
        (MF_MT_ALL_SAMPLES_INDEPENDENT, 1),
        (MF_MT_VIDEO_ROTATION, 0),
        (MF_MT_FIXED_SIZE_SAMPLES, 1),
    ] {
        let hr = mf_attr_set_u32(ptr, &key, value);
        if hr < 0 {
            return Err(hr);
        }
    }
    let mut area = [0u8; 16];
    area[8..12].copy_from_slice(&layout.size.width.to_le_bytes());
    area[12..].copy_from_slice(&layout.size.height.to_le_bytes());
    for key in [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE] {
        let hr = set_blob(ptr, &key, &area);
        if hr < 0 {
            return Err(hr);
        }
    }
    if layout.kind == MF_VIDEO_FORMAT_RGB8 {
        let mut palette = [0u8; 1024];
        for (value, color) in palette.chunks_exact_mut(4).enumerate() {
            // libavutil RGB8 uses a 3:3:2 palette, in RGBQUAD order here.
            color[0] = ((value & 3) * 85) as u8;
            color[1] = (((value >> 2) & 7) * 255 / 7) as u8;
            color[2] = ((value >> 5) * 255 / 7) as u8;
        }
        let hr = set_blob(ptr, &MF_MT_PALETTE, &palette);
        if hr < 0 {
            return Err(hr);
        }
    }
    Ok(media)
}

pub(super) unsafe extern "win64" fn available_output(
    this: This,
    id: u32,
    index: u32,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (size, rate, aspect) = {
        let state = ComObj::inner(this).state.lock().unwrap();
        let Some(input) = state.input.as_ref() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        (
            state.dimensions.unwrap_or(Dimensions::HD),
            input.rate,
            input.aspect,
        )
    };
    let Some(&kind) = OUTPUTS.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let layout = match Layout::new(size, kind, None) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    match output_media(layout, rate, aspect) {
        Ok(media) => {
            out.write_unaligned(media.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn set_input(
    this: This,
    id: u32,
    media: Object,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !MFT_SET_TYPE_TEST_ONLY != 0 {
        return E_INVALIDARG;
    }
    let mut replace = State::default();
    if !media.is_null() {
        match subtype(media) {
            Ok(IV50) => {}
            Ok(_) => return MF_E_INVALIDMEDIATYPE,
            Err(hr) => return hr,
        }
        replace.dimensions = match mf_attr_get_u64(media, &MF_MT_FRAME_SIZE)
            .map(Dimensions::new)
            .transpose()
        {
            Ok(size) => size,
            Err(hr) => return hr,
        };
        if flags & MFT_SET_TYPE_TEST_ONLY != 0 {
            return S_OK;
        }
        let rate = checked_ratio(mf_attr_get_u64(media, &MF_MT_FRAME_RATE), DEFAULT_RATE);
        let aspect = checked_ratio(mf_attr_get_u64(media, &MF_MT_PIXEL_ASPECT_RATIO), SQUARE);
        replace.input = Some(Arc::new(Input {
            media: ComPtr::retain(media).unwrap(),
            rate,
            aspect,
        }));
    }
    if flags & MFT_SET_TYPE_TEST_ONLY == 0 {
        std::mem::swap(
            &mut *ComObj::inner(this).state.lock().unwrap(),
            &mut replace,
        );
    }
    S_OK
}

pub(super) unsafe extern "win64" fn set_output(
    this: This,
    id: u32,
    media: Object,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags & !MFT_SET_TYPE_TEST_ONLY != 0 {
        return E_INVALIDARG;
    }
    let transform = ComObj::inner(this);
    if media.is_null() {
        if flags & MFT_SET_TYPE_TEST_ONLY == 0 {
            let old = transform.state.lock().unwrap().output.take();
            drop(old);
        }
        return S_OK;
    }
    let Some(input) = transform.state.lock().unwrap().input.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    let kind = match subtype(media) {
        Ok(kind) => kind,
        Err(hr) => return hr,
    };
    let Some(size) =
        mf_attr_get_u64(media, &MF_MT_FRAME_SIZE).and_then(|s| Dimensions::new(s).ok())
    else {
        return MF_E_INVALIDMEDIATYPE;
    };
    let stride = mf_attr_get_u32(media, &MF_MT_DEFAULT_STRIDE).map(|s| s as i32);
    let layout = match Layout::new(size, kind, stride) {
        Ok(layout) => layout,
        Err(hr) => return hr,
    };
    if mf_attr_get_u32(media, &MF_MT_SAMPLE_SIZE).is_some_and(|bytes| bytes < layout.bytes) {
        return MF_E_INVALIDMEDIATYPE;
    }
    let replacement = (flags & MFT_SET_TYPE_TEST_ONLY == 0).then(|| {
        Arc::new(Output {
            media: ComPtr::retain(media).unwrap(),
            layout,
        })
    });
    let mut state = transform.state.lock().unwrap();
    if !state.input.as_ref().is_some_and(|v| Arc::ptr_eq(v, &input)) {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if state.dimensions.is_some_and(|active| active != size) {
        return MF_E_INVALIDMEDIATYPE;
    }
    if let Some(replacement) = replacement {
        let old = state.output.replace(replacement);
        drop(state);
        drop(old);
    }
    S_OK
}

pub(super) unsafe extern "win64" fn current_input(
    this: This,
    id: u32,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(input) = ComObj::inner(this).state.lock().unwrap().input.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    return_object(&input.media, out)
}
pub(super) unsafe extern "win64" fn current_output(
    this: This,
    id: u32,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(output) = ComObj::inner(this).state.lock().unwrap().output.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    return_object(&output.media, out)
}
