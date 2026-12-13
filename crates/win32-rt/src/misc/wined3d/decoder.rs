//! Wine 12 dlls/wined3d/decoder.c and include/dxva.h, LGPL-2.1-or-later.
//! Retain the output view between BeginFrame and EndFrame. Status becomes
//! available only after a real VideoToolbox frame reaches the guest surface.
use super::*;
use crate::misc::{
    mfplat::format_helpers::MF_VIDEO_FORMAT_NV12, msmpeg2vdec::vt_h264::VtH264Decoder,
};
#[path = "h264.rs"]
mod h264;

// DXVA_ModeH264_VLD_NoFGT (DXVA_ModeH264_E).
const AVC: [u8; 16] = [
    0x68, 0xbe, 0x81, 0x1b, 0xc7, 0xa0, 0xd3, 0x11, 0xb9, 0x84, 0, 0xc0, 0x4f, 0x2e, 0x73, 0xc5,
];

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn available() -> bool {
    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    }
    unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*b"avc1")) != 0 }
}
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn available() -> bool {
    false
}

pub unsafe extern "win64" fn wined3d_adapter_get_decode_profile_count(adapter: usize) -> u32 {
    u32::from(is::<Adapter>(adapter) && available())
}
pub unsafe extern "win64" fn wined3d_adapter_get_decode_profile(
    adapter: usize,
    index: u32,
    profile: usize,
) -> i32 {
    if !output::<[u8; 16]>(profile) || index >= wined3d_adapter_get_decode_profile_count(adapter) {
        return E_INVALIDARG;
    }
    write(profile, AVC);
    S_OK
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct DecoderDesc {
    pub codec: [u8; 16],
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub long: u8,
}
const _: () = assert!(std::mem::size_of::<DecoderDesc>() == 32);
struct Decoder {
    device: Owned,
    desc: DecoderDesc,
    buffers: [Owned; 4],
    view: Option<(Owned, ViewInfo)>,
    feedback: Option<[u8; 12]>,
    codec: VtH264Decoder,
}
unsafe fn decoder_buffer(dev: usize, size: u32) -> Result<Owned, i32> {
    let mut res = 0usize;
    let desc = [size, 0, 0, 14, 0, 0];
    let hr = wined3d_buffer_create(
        dev,
        desc.as_ptr() as usize,
        0,
        0,
        0,
        &mut res as *mut _ as usize,
    );
    if hr < 0 {
        return Err(hr);
    }
    Owned::adopt::<Resource>(res).ok_or(E_FAIL)
}
impl Decoder {
    unsafe fn new(dev: usize, desc: DecoderDesc) -> Result<Self, i32> {
        let device = Owned::acquire::<Device>(dev).ok_or(E_INVALIDARG)?;
        let adapter = access::<Device, _>(dev, |d| d.adapter).ok_or(E_INVALIDARG)?;
        if desc.codec != AVC
            || wined3d_adapter_get_decode_profile_count(adapter) == 0
            || desc.width == 0
            || desc.height == 0
            || desc.width > 8192
            || desc.height > 8192
            || (desc.width | desc.height) & 1 != 0
            || desc.long > 1
            || !matches!(desc.format, 100 | NV12)
        {
            return Err(E_INVALIDARG);
        }
        let buffers = [
            decoder_buffer(dev, h264::PARAMS as u32)?,
            decoder_buffer(dev, h264::MATRIX as u32)?,
            decoder_buffer(dev, h264::CONTROL as u32)?,
            decoder_buffer(dev, desc.width * desc.height)?,
        ];
        Ok(Self {
            device,
            desc,
            buffers,
            view: None,
            feedback: None,
            codec: VtH264Decoder::new(),
        })
    }
    fn bytes(&self, slot: usize, size: u32) -> Result<Vec<u8>, i32> {
        if size == 0 {
            return Err(E_INVALIDARG);
        }
        let data = capture(self.buffers[slot].key(), 0, [0, 0, size, 1, 0, 1])
            .map_err(|_| E_INVALIDARG)?;
        // Only the private, tight snapshot is borrowed.
        Ok(unsafe { std::slice::from_raw_parts(data.addr() as *const u8, size as usize) }.to_vec())
    }
    unsafe fn decode(&mut self, size: u32, control_size: u32) -> Result<(), i32> {
        let (_, view) = self.view.as_ref().ok_or(E_INVALIDARG)?;
        let target = surface(view.resource, view.sub).ok_or(E_INVALIDARG)?;
        if target.busy {
            return Err(SURFACE_BUSY);
        }
        let params = self.bytes(0, h264::PARAMS as u32)?;
        let matrix = self.bytes(1, h264::MATRIX as u32)?;
        let slices = self.bytes(2, control_size)?;
        let stream = self.bytes(3, size)?;
        let (id, au) =
            h264::access_unit(&stream, &slices, self.desc.long != 0).ok_or(E_INVALIDARG)?;
        let (sps, pps) = h264::parameters(&params, &matrix, id, self.desc.width, self.desc.height)
            .ok_or(E_INVALIDARG)?;
        self.codec.configure(&sps, &pps).map_err(|e| {
            log::warn!("wined3d H.264 configuration rejected: {e}");
            NOT_AVAILABLE
        })?;
        let mut frames = self.codec.decode_avcc_au(&au, None, None).map_err(|e| {
            log::warn!("wined3d H.264 decode failed: {e}");
            E_FAIL
        })?;
        if frames.is_empty() {
            frames = self.codec.drain();
        }
        if frames.len() != 1 {
            return Err(E_FAIL);
        }
        let frame = frames.pop().ok_or(E_FAIL)?;
        if frame.width != view.width || frame.height != view.height {
            return Err(E_FAIL);
        }
        let pixels = frame.pack_to_subtype(&MF_VIDEO_FORMAT_NV12).ok_or(E_FAIL)?;
        let area = [0, 0, frame.width, frame.height, 0, 1];
        let data = Initial {
            data: pixels.as_ptr() as usize,
            row: frame.width,
            slice: pixels.len() as u32,
        };
        let hr = access::<Resource, _>(view.resource, |r| {
            let Some(sub) = r.subs.get(view.sub as usize) else {
                return E_INVALIDARG;
            };
            let hr = sub.upload(r.layout, area, data);
            if hr == S_OK {
                r.mark(view.sub, area);
            }
            hr
        })
        .unwrap_or(E_INVALIDARG);
        if hr < 0 {
            return Err(hr);
        }
        let mut status = [0u8; 12];
        status[..4].copy_from_slice(&params[12..16]);
        status[4] = params[4];
        status[5] = params[6] & 1;
        status[6] = 1;
        status[7] = 0xff;
        status[10..].fill(0xff);
        self.feedback = (status[..4] != [0; 4]).then_some(status);
        Ok(())
    }
}

pub unsafe extern "win64" fn wined3d_decoder_create(device: usize, desc: usize, dst: usize) -> i32 {
    let Some(desc) = read::<DecoderDesc>(desc) else {
        return E_INVALIDARG;
    };
    if !output::<usize>(dst) {
        return E_INVALIDARG;
    }
    match Decoder::new(device, desc) {
        Ok(d) => {
            write(dst, create(d));
            S_OK
        }
        Err(hr) => hr,
    }
}
pub unsafe extern "win64" fn wined3d_decoder_decref(decoder: usize) -> u32 {
    release::<Decoder>(decoder)
}
pub unsafe extern "win64" fn wined3d_decoder_get_buffer(decoder: usize, kind: u32) -> usize {
    let slot = match kind {
        0 => 0,
        4 => 1,
        5 => 2,
        6 => 3,
        _ => return 0,
    };
    access::<Decoder, _>(decoder, |d| d.buffers[slot].key()).unwrap_or(0)
}
pub unsafe extern "win64" fn wined3d_decoder_begin_frame(decoder: usize, view: usize) -> i32 {
    let Some(owner) = Owned::acquire::<VideoView>(view) else {
        return E_INVALIDARG;
    };
    let Some(info) = access::<VideoView, _>(view, |v| v.info) else {
        return E_INVALIDARG;
    };
    let Some(target) = surface(info.resource, info.sub) else {
        return E_INVALIDARG;
    };
    access::<Decoder, _>(decoder, |d| {
        if d.view.is_some()
            || info.device != d.device.key()
            || target.desc.format != d.desc.format
            || info.width != d.desc.width
            || info.height != d.desc.height
        {
            return E_INVALIDARG;
        }
        d.view = Some((owner, info));
        S_OK
    })
    .unwrap_or(E_INVALIDARG)
}
pub unsafe extern "win64" fn wined3d_decoder_end_frame(decoder: usize) -> i32 {
    if access::<Decoder, _>(decoder, |d| d.view.take())
        .flatten()
        .is_some()
    {
        S_OK
    } else {
        E_INVALIDARG
    }
}
pub unsafe extern "win64" fn wined3d_decoder_decode(
    decoder: usize,
    size: u32,
    control_size: u32,
) -> i32 {
    access::<Decoder, _>(decoder, |d| {
        d.decode(size, control_size).map_or_else(|e| e, |_| S_OK)
    })
    .unwrap_or(E_INVALIDARG)
}
pub unsafe extern "win64" fn wined3d_decoder_extension(
    decoder: usize,
    function: u32,
    _input: usize,
    _input_size: u32,
    dst: usize,
    size: u32,
) -> i32 {
    if function != 7 {
        return E_NOTIMPL;
    }
    if size < 12 || !output::<[u8; 12]>(dst) {
        return E_FAIL;
    }
    let Some(status) = access::<Decoder, _>(decoder, |d| d.feedback).flatten() else {
        return E_FAIL;
    };
    write(dst, status);
    S_OK
}
