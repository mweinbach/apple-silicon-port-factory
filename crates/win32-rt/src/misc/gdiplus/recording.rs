//! EMF and EMF+ recording into memory, files and COM streams. Adapted from Wine
//! 12.0-rc2 dlls/gdiplus/metafile.c, copyright (C) 2011 Vincent Povirk for
//! CodeWeavers, and dlls/gdiplus/graphicspath.c, copyright (C) 2007 Google
//! (Evan Stade). GDI record layouts follow include/wingdi.h and
//! dlls/gdi32/emfdc.c, copyright (C) 1999 Huw D M Davies, 2016 Alexandre
//! Julliard, 2021 Jacek Caban for CodeWeavers and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::{guest_buffer, GetDeviceCaps, GetObjectType};

type Handle = *mut c_void;
type SharedRecorder = Arc<Mutex<Recorder>>;
type Recorded<T> = Result<T, GpStatus>;

// Match the bounded reader in playback.rs. A file accepted at recording
// time must fit the same decoder when it is reloaded and played.
const MAX_RECORD: usize = 64 << 20;
const MAX_VERTICES: usize = 1 << 20;
const GRAPHICS_VERSION: u32 = 0xdbc0_1002;
const EMR_HEADER_BYTES: usize = 108;
const EMR_EOF_BYTES: usize = 20;
const PLUS_RECORD_BYTES: usize = 28; // EMR_GDICOMMENT prefix, signature and EMF+ header

#[derive(Clone, Copy)]
struct Device {
    pixels: [i32; 2],
    mm: [i32; 2],
    dpi: [f32; 2],
    logical: [i32; 2],
    flags: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Created,
    Drawing,
    Closed,
}

pub(super) struct Recorder {
    owner: usize,
    kind: u32,
    phase: Phase,
    stream: Option<usize>,
    device: Device,
    frame: Option<[i32; 4]>,
    content: Option<[f32; 4]>,
    bytes: Vec<u8>,
    records: u32,
    next_object: u16,
    interpolation_recorded: bool,
    state: state::GraphicsState,
}

fn release(stream: Option<usize>) {
    if let Some(stream) = stream {
        // The guest is free to re-enter GDI+ here. Never release while a
        // graphics, image-table, or recorder lock is held.
        unsafe {
            let _ = streams::invoke(stream as Handle, 2, 0, 0, 0);
        }
    }
}

pub(super) fn abandon(recorder: &SharedRecorder) {
    let stream = {
        let mut r = recorder.lock().unwrap_or_else(|e| e.into_inner());
        r.phase = Phase::Closed;
        r.bytes = Vec::new();
        r.stream.take()
    };
    release(stream);
}

impl Device {
    unsafe fn query(hdc: usize) -> Recorded<Self> {
        if !matches!(GetObjectType(hdc), 3 | 10) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let pixels = [GetDeviceCaps(hdc, 8), GetDeviceCaps(hdc, 10)];
        let mm = [GetDeviceCaps(hdc, 4), GetDeviceCaps(hdc, 6)];
        let logical = [GetDeviceCaps(hdc, 88), GetDeviceCaps(hdc, 90)];
        if pixels.iter().chain(&mm).chain(&logical).any(|&v| v <= 0) {
            return Err(STATUS_GENERIC_ERROR);
        }
        let dpi = std::array::from_fn(|i| (pixels[i] as f64 * 25.4 / mm[i] as f64) as f32);
        Ok(Self {
            pixels,
            mm,
            dpi,
            logical,
            flags: (GetDeviceCaps(hdc, 2) == 1) as u32,
        })
    }

    // The reference DC's physical dimensions control rclFrame. Its logical
    // LOGPIXELS values are distinct and go into the EMF+ header.
    fn frame(&self, rect: GpRectF, unit: u32) -> Recorded<[i32; 4]> {
        let [sx, sy] = match unit {
            2 => self.dpi.map(|v| 2540.0 / v),
            3 => [2540.0 / 72.0; 2],
            4 => [2540.0; 2],
            5 => [2540.0 / 300.0; 2],
            6 => [100.0; 2],
            7 => [1.0; 2],
            _ => return Err(STATUS_INVALID_PARAMETER),
        };
        let left = (rect.x * sx).trunc();
        let top = (rect.y * sy).trunc();
        checked_frame([left, top, left + rect.width * sx, top + rect.height * sy])
    }
}

fn checked_frame(values: [f32; 4]) -> Recorded<[i32; 4]> {
    if values
        .iter()
        .any(|&v| !v.is_finite() || (v as f64) < i32::MIN as f64 || (v as f64) > i32::MAX as f64)
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(values.map(|n| n as i32))
}

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn words(bytes: &mut [u8], values: &[u32]) {
    for (i, &n) in values.iter().enumerate() {
        put(bytes, i * 4, n);
    }
}

fn record_header(record: &mut [u8], kind: u16, flags: u16, len: usize) {
    let size = record.len();
    words(
        record,
        &[
            70,
            size as u32,
            (size - 12) as u32,
            u32::from_le_bytes(*b"EMF+"),
            kind as u32 | ((flags as u32) << 16),
            (size - 16) as u32,
            len as u32,
        ],
    );
}

impl Recorder {
    fn new(
        device: Device,
        kind: u32,
        frame: Option<[i32; 4]>,
        description: &[u16],
    ) -> Recorded<Self> {
        let size = (EMR_HEADER_BYTES + description.len() * 2 + 3) & !3;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        bytes.resize(size, 0);

        // rclBounds describes GDI output. It remains empty for EMF+-only
        // files. EmfOnly and Dual acquire GDI bounds during finalization.
        words(&mut bytes, &[1, size as u32, 0, 0, u32::MAX, u32::MAX]);
        words(&mut bytes[40..], &[0x464d_4520, 0x0001_0000]);
        put(&mut bytes, 56, 1); // one reserved GDI handle, zero reserved word
        if !description.is_empty() {
            words(
                &mut bytes[60..],
                &[description.len() as u32, EMR_HEADER_BYTES as u32],
            );
            for (dst, ch) in bytes[EMR_HEADER_BYTES..]
                .chunks_exact_mut(2)
                .zip(description)
            {
                dst.copy_from_slice(&ch.to_le_bytes());
            }
        }
        for i in 0..2 {
            put(&mut bytes, 72 + 4 * i, device.pixels[i] as u32);
            put(&mut bytes, 80 + 4 * i, device.mm[i] as u32);
            let microns = device.mm[i]
                .checked_mul(1000)
                .ok_or(STATUS_INVALID_PARAMETER)?;
            put(&mut bytes, 100 + 4 * i, microns as u32);
        }
        let mut r = Self {
            owner: 0,
            kind,
            phase: Phase::Created,
            stream: None,
            device,
            frame,
            content: None,
            bytes,
            records: 1,
            next_object: 0,
            interpolation_recorded: false,
            state: state::GraphicsState::default(),
        };
        r.record(0x4001, 0, 16, |data| {
            words(
                data,
                &[
                    GRAPHICS_VERSION,
                    device.flags,
                    device.logical[0] as u32,
                    device.logical[1] as u32,
                ],
            )
        })?;
        Ok(r)
    }

    // Reserve the two EOF records up front so a rejected oversize operation
    // leaves a valid, completable metafile. Keep DataSize separate from padding.
    fn record(
        &mut self,
        kind: u16,
        flags: u16,
        len: usize,
        encode: impl FnOnce(&mut [u8]),
    ) -> Recorded<()> {
        if len > MAX_RECORD {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let size = PLUS_RECORD_BYTES + ((len + 3) & !3);
        let start = self.bytes.len();
        let tail = PLUS_RECORD_BYTES + EMR_EOF_BYTES;
        if start + size + tail > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.bytes
            .try_reserve(size + tail)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.bytes.resize(start + size, 0);
        let record = &mut self.bytes[start..];
        record_header(record, kind, flags, len);
        encode(&mut record[PLUS_RECORD_BYTES..PLUS_RECORD_BYTES + len]);
        self.records += 1;
        Ok(())
    }

    // A failed multi-record operation must not leak a partial object table
    // update or change the state of the next successful operation.
    fn draw(&mut self, encode: impl FnOnce(&mut Self) -> Recorded<()>) -> Recorded<()> {
        if self.phase != Phase::Drawing {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let saved = (
            self.bytes.len(),
            self.records,
            self.next_object,
            self.content,
            self.interpolation_recorded,
            self.state.clone(),
        );
        if let Err(status) = encode(self) {
            self.bytes.truncate(saved.0);
            (
                _,
                self.records,
                self.next_object,
                self.content,
                self.interpolation_recorded,
                self.state,
            ) = saved;
            return Err(status);
        }
        Ok(())
    }

    fn adjust_frame(&mut self, x: f32, y: f32) -> Recorded<()> {
        if !x.is_finite() || !y.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if self.frame.is_none() {
            let [sx, sy] = self.device.dpi.map(|v| 2540.0 / v);
            let [l, t, r, b] = self.content.unwrap_or([x, y, x, y]);
            let bounds = [x.min(l), y.min(t), x.max(r), y.max(b)];
            checked_frame([
                (bounds[0] * sx).floor(),
                (bounds[1] * sy).floor(),
                (bounds[2] * sx).ceil(),
                (bounds[3] * sy).ceil(),
            ])?;
            self.content = Some(bounds);
        }
        Ok(())
    }

    fn frame_rect(&self) -> Recorded<[i32; 4]> {
        if let Some(frame) = self.frame {
            return Ok(frame);
        }
        let [sx, sy] = self.device.dpi.map(|v| 2540.0 / v);
        let [l, t, r, b] = self.content.unwrap_or([0.0, 0.0, -1.0, -1.0]);
        checked_frame([
            (l * sx).floor(),
            (t * sy).floor(),
            (r * sx).ceil(),
            (b * sy).ceil(),
        ])
    }

    fn complete(&mut self) -> Recorded<Vec<u8>> {
        let frame = self.frame_rect()?;
        Ok(Self::seal(
            std::mem::take(&mut self.bytes),
            frame,
            self.records,
        ))
    }

    // Every successful append reserves both EOF records. A live snapshot
    // reserves the same tail in its private copy before releasing the lock.
    fn seal(mut bytes: Vec<u8>, frame: [i32; 4], records: u32) -> Vec<u8> {
        let at = bytes.len();
        let end = at + PLUS_RECORD_BYTES;
        let size = end + EMR_EOF_BYTES;
        bytes.resize(size, 0);
        record_header(&mut bytes[at..end], 0x4002, 0, 0);
        words(
            &mut bytes[end..],
            &[14, EMR_EOF_BYTES as u32, 0, 16, EMR_EOF_BYTES as u32],
        );
        words(&mut bytes[24..], &frame.map(|v| v as u32));
        words(&mut bytes[48..], &[size as u32, records + 2]);
        bytes
    }
}

enum Sink {
    File(LPCWSTR),
    Stream(Handle),
}

impl Sink {
    unsafe fn retain(self) -> Recorded<Option<usize>> {
        match self {
            Self::File(filename) if filename.is_null() => Ok(None),
            Self::File(filename) => {
                let mut stream = std::ptr::null_mut();
                let status = streams::GdipCreateStreamOnFile(filename, 0x4000_0000, &mut stream);
                if status != STATUS_OK {
                    return Err(status);
                }
                Ok(Some(stream as usize))
            }
            Self::Stream(stream) => {
                // Reject an incomplete vtable before calling AddRef. A failed
                // output sink must never leave us holding an unreleasable ref.
                streams::method(stream, 2)?;
                streams::method(stream, 4)?;
                streams::invoke(stream, 1, 0, 0, 0)?;
                Ok(Some(stream as usize))
            }
        }
    }
}

unsafe fn description(ptr: LPCWSTR) -> Recorded<Vec<u16>> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    if !guest_buffer(ptr, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if ptr.read_unaligned() == 0 {
        return Ok(Vec::new());
    }

    // GDI+ accepts one NUL-terminated description. ENHMETAHEADER stores
    // two terminated strings followed by a final NUL. Don't look for a
    // second guest string past the caller's allocation.
    let mut desc = streams::filename(ptr).ok_or(STATUS_INVALID_PARAMETER)?;
    desc.extend([0, 0]);
    Ok(desc)
}

unsafe fn begin<R: Copy + Into<GpRectF>>(
    sink: Sink,
    hdc: usize,
    kind: u32,
    frame: *const R,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> Recorded<()> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    if hdc == 0
        || !(3..=5).contains(&kind)
        || !guest_buffer(out, 1, true)
        || matches!(sink, Sink::Stream(s) if s.is_null())
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let device = Device::query(hdc)?;
    let frame = if frame.is_null() {
        None
    } else {
        if !guest_buffer(frame, 1, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Some(device.frame(frame.read_unaligned().into(), unit)?)
    };
    let mut recording = Recorder::new(device, kind, frame, &description(desc)?)?;
    recording.stream = sink.retain()?;
    // AddRef is a guest callback, which may have shut GDI+ down.
    if !is_initialized() || !guest_buffer(out, 1, true) {
        release(recording.stream);
        return Err(if is_initialized() {
            STATUS_INVALID_PARAMETER
        } else {
            STATUS_GDIPLUS_NOT_INITIALIZED
        });
    }
    let recorder = Arc::new(Mutex::new(recording));
    let initial = GpRectF {
        x: 0.,
        y: 0.,
        width: 1.,
        height: 1.,
    };
    let owner = match metafile::begin_recording(
        recorder.clone(),
        kind,
        initial,
        device.dpi[0],
        device.dpi[1],
        device.logical,
        device.flags,
    ) {
        Ok(handle) => handle,
        Err(status) => {
            abandon(&recorder);
            return Err(status);
        }
    };
    let mut r = recorder.lock().unwrap_or_else(|e| e.into_inner());
    if r.phase != Phase::Created {
        return Err(STATUS_WRONG_STATE);
    }
    r.owner = owner;
    out.write_unaligned(owner as Handle);
    Ok(())
}

pub unsafe extern "win64" fn GdipRecordMetafile(
    hdc: usize,
    kind: u32,
    frame: *const GpRectF,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(
        Sink::File(std::ptr::null()),
        hdc,
        kind,
        frame,
        unit,
        desc,
        out,
    )
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipRecordMetafileI(
    hdc: usize,
    kind: u32,
    frame: *const GpRect,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(
        Sink::File(std::ptr::null()),
        hdc,
        kind,
        frame,
        unit,
        desc,
        out,
    )
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipRecordMetafileFileName(
    filename: LPCWSTR,
    hdc: usize,
    kind: u32,
    frame: *const GpRectF,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(Sink::File(filename), hdc, kind, frame, unit, desc, out).map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipRecordMetafileFileNameI(
    filename: LPCWSTR,
    hdc: usize,
    kind: u32,
    frame: *const GpRect,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(Sink::File(filename), hdc, kind, frame, unit, desc, out).map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipRecordMetafileStream(
    stream: Handle,
    hdc: usize,
    kind: u32,
    frame: *const GpRectF,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(Sink::Stream(stream), hdc, kind, frame, unit, desc, out).map_or_else(|e| e, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipRecordMetafileStreamI(
    stream: Handle,
    hdc: usize,
    kind: u32,
    frame: *const GpRect,
    unit: u32,
    desc: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    begin(Sink::Stream(stream), hdc, kind, frame, unit, desc, out).map_or_else(|e| e, |_| STATUS_OK)
}

// EMF-only and dual files require an actual GDI rendition. Keep the original
// EMF+ drawing commands until the frame and the down-level DPI limit are
// known. Replay uses a private image and never re-enters the recording DC.
#[derive(Default)]
struct GdiBody {
    bytes: Vec<u8>,
    count: u32,
    bounds: Option<[i32; 4]>,
    brush_slot: bool,
}

fn checked(status: GpStatus) -> Recorded<()> {
    if status == STATUS_OK {
        Ok(())
    } else {
        Err(status)
    }
}

fn unpack_point(pair: u32) -> [i32; 2] {
    [pair as i16 as i32, (pair >> 16) as i16 as i32]
}

// Convert exactly representable EMF+ rectangles to inclusive GDI device
// bounds. Fractional edges require the image renderer's coverage rules.
fn clipped_rect(data: &[u8], short: bool, clip: [i32; 4]) -> Recorded<Option<[i32; 4]>> {
    let [x, y, w, h] = if short {
        let [x, y] = unpack_point(metafile::dword(data, 0)?);
        let [w, h] = unpack_point(metafile::dword(data, 4)?);
        [x, y, w, h]
    } else {
        let mut rect = [0; 4];
        for (i, v) in rect.iter_mut().enumerate() {
            let f = f32::from_bits(metafile::dword(data, 4 * i)?);
            *v = f as i32;
            if *v as f64 != f as f64 {
                return Ok(None);
            }
        }
        rect
    };
    if w <= 0 || h <= 0 {
        return Ok(Some([0, 0, -1, -1]));
    }
    Ok(Some([
        x.max(clip[0]),
        y.max(clip[1]),
        x.saturating_add(w - 1).min(clip[2]),
        y.saturating_add(h - 1).min(clip[3]),
    ]))
}

fn device_area(bounds: GpRectF) -> GpRect {
    let nearest = |v: f32| (v + 0.5).floor() as i32;
    GpRect {
        x: nearest(bounds.x),
        y: nearest(bounds.y),
        width: nearest(bounds.width),
        height: nearest(bounds.height),
    }
}

fn inclusive(area: GpRect) -> Recorded<[i32; 4]> {
    Ok([
        area.x,
        area.y,
        area.x
            .checked_add(area.width - 1)
            .ok_or(STATUS_INVALID_PARAMETER)?,
        area.y
            .checked_add(area.height - 1)
            .ok_or(STATUS_INVALID_PARAMETER)?,
    ])
}

impl GdiBody {
    fn record(&mut self, kind: u32, size: usize) -> Recorded<&mut [u8]> {
        let end = self
            .bytes
            .len()
            .checked_add(size)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        if size < 8 || size & 3 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if size - 8 > MAX_RECORD || end > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let start = self.bytes.len();
        self.bytes
            .try_reserve(size)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.bytes.resize(end, 0);
        self.count += 1;
        let dst = &mut self.bytes[start..];
        words(dst, &[kind, size as u32]);
        Ok(dst)
    }

    fn comment(&mut self, data: &[u8]) -> Recorded<()> {
        let n = data.len();
        let dst = self.record(70, 12 + ((n + 3) & !3))?;
        put(dst, 8, n as u32);
        dst[12..12 + n].copy_from_slice(data);
        Ok(())
    }

    fn command(&mut self, kind: u32, data: &[u32]) -> Recorded<()> {
        let out = self.record(kind, 8 + 4 * data.len())?;
        words(&mut out[8..], data);
        Ok(())
    }

    // Reuse handle 1 only after deselecting and deleting the last brush.
    // SaveDC protects the caller's selected objects, clip and polygon mode.
    fn select_solid(&mut self, color: u32, bounds: [i32; 4]) -> Recorded<()> {
        if !self.brush_slot {
            self.command(33, &[])?;
            self.command(37, &[0x8000_0008])?; // NULL_PEN
            self.command(19, &[1])?; // ALTERNATE
            self.brush_slot = true;
        }
        let [l, t, r, b] = self.bounds.unwrap_or(bounds);
        self.bounds = Some([
            l.min(bounds[0]),
            t.min(bounds[1]),
            r.max(bounds[2]),
            b.max(bounds[3]),
        ]);
        // ARGB to GDI COLORREF (00BBGGRR).
        self.command(39, &[1, 0, color.swap_bytes() >> 8, 0])?;
        self.command(37, &[1])
    }

    fn delete_solid(&mut self) -> Recorded<()> {
        self.command(37, &[0x8000_0005])?; // NULL_BRUSH
        self.command(40, &[1])
    }

    fn rectangle(&mut self, color: u32, bounds: [i32; 4]) -> Recorded<()> {
        if bounds[0] <= bounds[2] && bounds[1] <= bounds[3] {
            self.select_solid(color, bounds)?;
            // EMR_RECTANGLE in compatible mode has inclusive right/bottom.
            self.command(43, &bounds.map(|v| v as u32))?;
            self.delete_solid()?;
        }
        Ok(())
    }

    fn polygon(&mut self, color: u32, path: &[u8], clip: [i32; 4]) -> Recorded<bool> {
        let n = metafile::dword(path, 4)? as usize;
        if !(3..=MAX_VERTICES).contains(&n) {
            return Ok(false);
        }
        let short = match metafile::dword(path, 8)? {
            0x4000 => true,
            0 => false,
            _ => return Ok(false),
        };
        let coords = n * if short { 4 } else { 8 };
        let end = 12 + coords;
        let types = path.get(end..end + n).ok_or(STATUS_INVALID_PARAMETER)?;
        let mut counts = Vec::new();
        let mut first = 0;
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut scale = 1.0f32;
        for (i, &ty) in types.iter().enumerate() {
            if ty & 7 > 1 || (i == 0 && ty & 7 != 0) {
                return Ok(false);
            }
            if i > 0 && ty & 7 == 0 {
                if i - first < 3 {
                    return Ok(false);
                }
                counts.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
                counts.push((i - first) as u32);
                first = i;
            }
            // Packed POINTS are immediately reusable. For PointF find a
            // common binary scale so every logical GDI POINT represents
            // the original coordinate exactly under EMR_SETWORLDTRANSFORM.
            let [x, y] = if short {
                unpack_point(metafile::dword(path, 12 + 4 * i)?).map(|v| v as f32)
            } else {
                let pair = [
                    f32::from_bits(metafile::dword(path, 12 + 8 * i)?),
                    f32::from_bits(metafile::dword(path, 16 + 8 * i)?),
                ];
                for value in pair {
                    if !value.is_finite() {
                        return Err(STATUS_INVALID_PARAMETER);
                    }
                    while (value * scale).fract() != 0. {
                        scale *= 2.;
                        if !scale.is_finite() {
                            return Ok(false);
                        }
                    }
                }
                pair
            };
            bounds[0] = bounds[0].min(x.floor() as i32);
            bounds[1] = bounds[1].min(y.floor() as i32);
            bounds[2] = bounds[2].max(x.ceil() as i32);
            bounds[3] = bounds[3].max(y.ceil() as i32);
        }
        if n - first < 3 {
            return Ok(false);
        }
        let visible = [
            bounds[0].max(clip[0]),
            bounds[1].max(clip[1]),
            bounds[2].min(clip[2]),
            bounds[3].min(clip[3]),
        ];
        if visible[0] > visible[2] || visible[1] > visible[3] {
            return Ok(true);
        }
        let scoped = visible != bounds || scale != 1.;
        self.select_solid(color, visible)?;
        if scoped {
            self.command(33, &[])?;
        }
        if visible != bounds {
            // The clip operates in unscaled device coordinates with exclusive
            // right/bottom. Restore it before reusing the brush handle.
            let (Some(right), Some(bottom)) = (clip[2].checked_add(1), clip[3].checked_add(1))
            else {
                return Ok(false);
            };
            self.command(30, &[clip[0], clip[1], right, bottom].map(|v| v as u32))?;
        }
        if scale != 1. {
            let unit = 1. / scale;
            self.command(35, &[unit, 0., 0., unit, 0., 0.].map(f32::to_bits))?;
        }
        let out = if counts.is_empty() {
            let out = self.record(if short { 86 } else { 3 }, 28 + coords)?;
            put(out, 24, n as u32);
            out
        } else {
            counts.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
            counts.push((n - first) as u32);
            let out = self.record(if short { 91 } else { 8 }, 32 + 4 * counts.len() + coords)?;
            words(&mut out[24..], &[counts.len() as u32, n as u32]);
            words(&mut out[32..], &counts);
            out
        };
        words(&mut out[8..], &visible.map(|v| v as u32));
        let start = out.len() - coords;
        if short {
            out[start..].copy_from_slice(&path[12..end]);
        } else {
            for i in (0..coords).step_by(4) {
                let v = f32::from_bits(metafile::dword(path, 12 + i)?) * scale;
                let logical = v as i32;
                // Decline the entire vector pass rather than round, clamp
                // or truncate any component that cannot fit a POINT.
                if logical as f64 != v as f64 {
                    return Ok(false);
                }
                put(out, start + i, logical as u32);
            }
        }
        if scoped {
            self.command(34, &[u32::MAX])?;
        }
        self.delete_solid()?;
        Ok(true)
    }

    // Only consume the record shapes emitted by our own encoder. If a
    // complex clip, antialiasing, translucent brush or inexact coordinate
    // requires compositing, discard the entire sequence and render once.
    fn vectors(image: &metafile::Metafile, dual: bool) -> Recorded<Option<Self>> {
        let area = device_area(image.bounds);
        if area.width <= 0 || area.height <= 0 {
            return Ok(None);
        }
        let frame = inclusive(area)?;
        let mut clip = frame;
        let mut gdi = Self::default();
        let mut pending = None;
        let mut emit = |kind: u32, flags: u32, data: &[u8]| -> Recorded<bool> {
            match kind {
                // These properties have no effect on opaque solid fills.
                1 | 14 | 0x4001 | 0x4002 | 0x401d | 0x401f..=0x4021 | 0x4023 | 0x4024 => {}
                0x401e if flags & 1 == 0 => {}
                0x4031 => clip = frame,
                0x4032 if flags == 0 => {
                    let Some(next) = clipped_rect(data, false, frame)? else {
                        return Ok(false);
                    };
                    clip = next;
                }
                0x4003 => {
                    if !dual {
                        gdi.comment(data)?;
                    }
                }
                0x4008 if flags >> 8 == 3 && pending.is_none() => {
                    let mut path = Vec::new();
                    path.try_reserve_exact(data.len())
                        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                    path.extend_from_slice(data);
                    pending = Some((flags & 255, path));
                }
                0x4009 | 0x400a | 0x4014 => {
                    let color = metafile::dword(data, 0)?;
                    if color >> 24 != 255 {
                        return Ok(false);
                    }
                    if kind == 0x4009 {
                        gdi.rectangle(color, clip)?;
                    } else if kind == 0x400a
                        && matches!(flags, 0xc000 | 0x8000)
                        && metafile::dword(data, 4)? == 1
                    {
                        let Some(bounds) = clipped_rect(&data[8..], flags & 0x4000 != 0, clip)?
                        else {
                            return Ok(false);
                        };
                        gdi.rectangle(color, bounds)?;
                    } else if kind == 0x4014 {
                        let Some((id, path)) = pending.take() else {
                            return Ok(false);
                        };
                        if flags != (0x8000 | id) || !gdi.polygon(color, &path, clip)? {
                            return Ok(false);
                        }
                    } else {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
            Ok(true)
        };
        let mut result = Ok(true);
        checked(image.visit(|ty, flags, data| {
            result = emit(ty, flags, data);
            result == Ok(true)
        }))?;
        if !result? || pending.is_some() {
            return Ok(None);
        }
        if gdi.brush_slot {
            gdi.command(34, &[u32::MAX])?; // RestoreDC(-1)
        }
        Ok(Some(gdi))
    }

    // EMRSTRETCHDIBITS and EMRALPHABLEND offsets include the 8-byte EMR.
    // The DIB is top-down BGRA. AC_SRC_ALPHA requires premultiplied channels.
    fn bitmap(&mut self, area: GpRect, w: u32, h: u32, pixels: &[u8]) -> Recorded<()> {
        let GpRect {
            x,
            y,
            width,
            height,
        } = area;
        let bounds = inclusive(area)?;
        let opaque = pixels.chunks_exact(4).all(|p| p[3] == 255);
        let (kind, offset) = if opaque { (81, 80) } else { (114, 108) };
        let n = pixels.len() as u32;
        let start = offset + 40;
        let out = self.record(kind, start + pixels.len())?;
        words(&mut out[8..], &bounds.map(|v| v as u32));
        words(&mut out[24..], &[x as u32, y as u32]);
        if opaque {
            words(
                &mut out[32..],
                &[
                    0,
                    0,
                    w,
                    h,
                    80,
                    40,
                    120,
                    n,
                    0,
                    0x00cc_0020,
                    width as u32,
                    height as u32,
                ],
            );
        } else {
            words(
                &mut out[32..],
                &[width as u32, height as u32, 0x01ff_0000, 0, 0],
            );
            words(&mut out[52..], &MATRIX_IDENTITY.map(f32::to_bits));
            words(&mut out[76..], &[0, 0, 108, 40, 148, n, w, h]);
        }
        words(
            &mut out[offset..],
            &[40, w, (-(h as i32)) as u32, 0x0020_0001, 0, n, 0, 0, 0, 0],
        );
        out[start..].copy_from_slice(pixels);
        Ok(())
    }

    fn rasterize<const LIMIT: usize>(
        &mut self,
        file: Handle,
        image: &metafile::Metafile,
        limit: u32,
    ) -> Recorded<()> {
        let area = device_area(image.bounds);
        if area.width <= 0 || area.height <= 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let scaled = |extent: i32, dpi: f32| {
            let scale = (limit as f64 / dpi as f64).min(1.0);
            ((extent as f64 * scale).round() as u32).max(1)
        };
        let w = scaled(area.width, image.xres);
        let h = scaled(area.height, image.yres);
        if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        // GDI bitmap records cannot be continued like EMF+ objects. Spread
        // large frames over balanced horizontal strips, using one projection
        // for all of them so neither the content nor its origin drifts.
        let max_rows = LIMIT.saturating_sub(148) / (4 * w as usize);
        if max_rows == 0 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let count = (h as usize).div_ceil(max_rows);
        let budget = 4 * w as usize * h as usize + 148 * count;
        if budget > MAX_OWNED_BYTES - self.bytes.len() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.bytes
            .try_reserve_exact(budget)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.bounds = Some(inclusive(area)?);
        let dest_y = |source_row: u32| {
            ((source_row as u64 * area.height as u64 + h as u64 / 2) / h as u64) as i32
        };
        for i in 0..count {
            let first = (i * h as usize / count) as u32;
            let end = ((i + 1) * h as usize / count) as u32;
            let tile = GpRect {
                y: area.y + dest_y(first),
                height: dest_y(end) - dest_y(first),
                ..area
            };
            self.raster_strip(file, area, tile, w, h, first..end)?;
        }
        Ok(())
    }

    fn raster_strip(
        &mut self,
        file: Handle,
        area: GpRect,
        tile: GpRect,
        w: u32,
        full_height: u32,
        rows: std::ops::Range<u32>,
    ) -> Recorded<()> {
        let h = rows.end - rows.start;
        let y = -(rows.start as f32);
        let mut bitmap = std::ptr::null_mut();
        let mut graphics = std::ptr::null_mut();
        unsafe {
            checked(GdipCreateBitmapFromScan0(
                w as i32,
                h as i32,
                0,
                PIXEL_FORMAT_32BPP_PARGB,
                std::ptr::null_mut(),
                &mut bitmap,
            ))?;
            let result = (|| {
                checked(GdipGetImageGraphicsContext(bitmap, &mut graphics))?;
                let points = [
                    GpPointF { x: 0., y },
                    GpPointF { x: w as f32, y },
                    GpPointF {
                        x: 0.,
                        y: y + full_height as f32,
                    },
                ];
                let draw = enumerate::draw(
                    graphics,
                    file,
                    points,
                    area.into(),
                    UNIT_PIXEL,
                    std::ptr::null(),
                );
                let close = GdipDeleteGraphics(graphics);
                checked(draw)?;
                checked(close)?;
                let entry = get_image(bitmap).ok_or(STATUS_INVALID_PARAMETER)?;
                let image = entry.lock().unwrap_or_else(|e| e.into_inner());
                let PixelBacking::Owned { bytes, stride } = &image.backing else {
                    return Err(STATUS_WRONG_STATE);
                };
                if *stride != 4 * w as usize || bytes.len() != *stride * h as usize {
                    return Err(STATUS_WRONG_STATE);
                }
                self.bitmap(tile, w, h, bytes)
            })();
            let dispose = GdipDisposeImage(bitmap);
            result?;
            checked(dispose)
        }
    }

    fn generate(
        file: Handle,
        image: &metafile::Metafile,
        dual: bool,
        limit: u32,
    ) -> Recorded<Self> {
        if let Some(vectors) = Self::vectors(image, dual)? {
            return Ok(vectors);
        }
        let mut gdi = Self::default();
        let mut drawable = false;
        let mut result = Ok(());
        checked(image.visit(|kind, _, payload| {
            match kind {
                0x4003 if !dual => result = gdi.comment(payload),
                0x4009..=0x401c | 0x4036 => drawable = true,
                _ => {}
            }
            result.is_ok()
        }))?;
        result?;
        if drawable {
            gdi.rasterize::<MAX_RECORD>(file, image, limit)?;
        }
        Ok(gdi)
    }

    fn merge(self, mut bytes: Vec<u8>, dual: bool) -> Recorded<Vec<u8>> {
        let header = metafile::dword(&bytes, 4)? as usize;
        let (at, count) = if dual {
            // The single-record EMF+ EOF comment and EMR_EOF stay last.
            // Ordinary GDI records outside an EmfPlusGetDC are ignored by
            // EMF+ players and rendered by GDI-only consumers.
            bytes[header + 18] |= 1;
            (
                bytes.len() - PLUS_RECORD_BYTES - EMR_EOF_BYTES,
                metafile::dword(&bytes, 52)?,
            )
        } else {
            let eof = bytes.len() - EMR_EOF_BYTES;
            bytes.copy_within(eof.., header);
            bytes.truncate(header + EMR_EOF_BYTES);
            (header, 2)
        };
        let old = bytes.len();
        let size = old
            .checked_add(self.bytes.len())
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        if size > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        bytes
            .try_reserve_exact(self.bytes.len())
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        bytes.resize(size, 0);
        let tail = at + self.bytes.len();
        bytes.copy_within(at..old, tail);
        bytes[at..tail].copy_from_slice(&self.bytes);
        if let Some(bounds) = self.bounds {
            words(&mut bytes[8..], &bounds.map(|v| v as u32));
        }
        if self.brush_slot {
            put(&mut bytes, 56, 2);
        }
        words(&mut bytes[48..], &[size as u32, count + self.count]);
        Ok(bytes)
    }
}

fn legacy_output(owner: usize, kind: u32, bytes: Vec<u8>) -> Recorded<Vec<u8>> {
    if kind == 4 {
        return Ok(bytes);
    }
    let dual = kind == 5;
    let mut limit = 0;
    let mut file = std::ptr::null_mut();
    unsafe {
        checked(metafile::GdipGetMetafileDownLevelRasterizationLimit(
            owner as Handle,
            &mut limit,
        ))?;
        checked(metafile::load(bytes, &mut file))?;
    }
    let result = (|| {
        let image = metafile::get(file).ok_or(STATUS_INVALID_PARAMETER)?;
        let gdi = GdiBody::generate(file, &image, dual, limit)?;
        Ok::<_, GpStatus>((gdi, image.enhanced()?))
    })();
    let dispose = metafile::dispose(file);
    let (gdi, raw) = result?;
    checked(dispose.ok_or(STATUS_INVALID_PARAMETER)?)?;
    let bytes = Arc::try_unwrap(raw).map_err(|_| STATUS_OBJECT_BUSY)?;
    gdi.merge(bytes, dual)
}

// ConvertToEmfPlus can read the current contents of a live EmfOnly
// recording, including one whose own graphics was supplied as reference.
// Copy the record prefix atomically, then release the mutex before any
// registry access or fallback playback. The sink and live stream stay open.
pub(super) fn snapshot(recorder: &SharedRecorder) -> Recorded<Vec<u8>> {
    let (owner, bytes) = {
        let r = recorder.lock().unwrap_or_else(|e| e.into_inner());
        if r.kind != 3 || r.phase == Phase::Closed {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let frame = r.frame_rect()?;
        let mut copy = Vec::new();
        copy.try_reserve_exact(r.bytes.len() + PLUS_RECORD_BYTES + EMR_EOF_BYTES)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        copy.extend_from_slice(&r.bytes);
        (r.owner, Recorder::seal(copy, frame, r.records))
    };
    legacy_output(owner, 3, bytes)
}

pub(super) fn finish(recorder: &SharedRecorder) -> GpStatus {
    let (owner, stream, kind, bytes) = {
        let mut r = recorder.lock().unwrap_or_else(|e| e.into_inner());
        if r.phase != Phase::Drawing {
            return STATUS_INVALID_PARAMETER;
        }
        r.phase = Phase::Closed;
        (r.owner, r.stream.take(), r.kind, r.complete())
    };
    let result = bytes
        .and_then(|data| legacy_output(owner, kind, data))
        .and_then(|data| {
            // Even if Write fails, the handle still owns the finalized in-memory
            // metafile. Never hold a runtime lock over IStream calls.
            let written = stream.map_or(Ok(()), |ptr| unsafe {
                streams::write_stream(ptr as Handle, &data)
            });
            let status = metafile::finish_recording(owner, data);
            written?;
            if status == STATUS_OK {
                Ok(())
            } else {
                Err(status)
            }
        });
    release(stream);
    result.map_or_else(|e| e, |_| STATUS_OK)
}

pub(super) fn frame_bounds(recorder: &SharedRecorder) -> Option<(i32, i32, i32, i32)> {
    let r = recorder.lock().unwrap_or_else(|e| e.into_inner());
    let [l, t, right, bottom] = r.frame?;
    let [sx, sy] = r.device.dpi.map(|v| v / 2540.);
    Some((
        (l as f32 * sx).round() as i32,
        (t as f32 * sy).round() as i32,
        (right as f32 * sx).round() as i32,
        (bottom as f32 * sy).round() as i32,
    ))
}

pub(super) fn bounds(recorder: &SharedRecorder) -> (i32, i32, i32, i32) {
    // An automatic frame grows with the recorded device-space content.
    frame_bounds(recorder).unwrap_or((-0x40_0000, -0x40_0000, 0x40_0000, 0x40_0000))
}

pub(super) fn graphics(metafile: Handle) -> Recorded<GpGraphicsObj> {
    let recorder = metafile::get(metafile)
        .and_then(|m| m.recorder.clone())
        .ok_or(STATUS_INVALID_PARAMETER)?;
    let [dpi_x, dpi_y] = {
        let mut r = recorder.lock().unwrap_or_else(|e| e.into_inner());
        if r.phase != Phase::Created || r.owner != metafile as usize {
            return Err(STATUS_INVALID_PARAMETER);
        }
        r.phase = Phase::Drawing;
        r.device.logical
    };
    Ok(GpGraphicsObj {
        target: GraphicsTarget::Recording(recorder),
        window: None,
        dc: None,
        state: state::GraphicsState::default(),
        saved: Vec::new(),
        dpi_x: dpi_x as f32,
        dpi_y: dpi_y as f32,
    })
}

fn with_recorder(g: &GpGraphicsObj, f: impl FnOnce(&mut Recorder) -> Recorded<()>) -> Recorded<()> {
    let GraphicsTarget::Recording(recorder) = &g.target else {
        return Err(STATUS_INVALID_PARAMETER);
    };
    recorder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .draw(|r| {
            r.sync(&g.state)?;
            f(r)
        })
}

pub unsafe extern "win64" fn GdipComment(
    graphics: Handle,
    size: u32,
    bytes: *const u8,
) -> GpStatus {
    state::with_graphics(graphics, |g| {
        let len = size as usize;
        if len > MAX_RECORD {
            return STATUS_OUT_OF_MEMORY;
        }
        if len == 0 || !guest_buffer(bytes, len, false) {
            return STATUS_INVALID_PARAMETER;
        }
        with_recorder(g, |r| {
            // GDI interprets this reserved prefix as an embedded EMF+
            // command stream, which cannot hold arbitrary private bytes.
            if r.kind == 3 {
                if len > MAX_RECORD - 4 {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                if len >= 4 && bytes.cast::<[u8; 4]>().read_unaligned() == *b"EMF+" {
                    return Err(STATUS_INVALID_PARAMETER);
                }
            }
            r.record(0x4003, 0, len, |out| {
                std::ptr::copy_nonoverlapping(bytes, out.as_mut_ptr(), len);
            })
        })
        .map_or_else(|e| e, |_| STATUS_OK)
    })
}

pub(super) fn clear(g: &GpGraphicsObj, color: u32) -> GpStatus {
    with_recorder(g, |r| r.record(0x4009, 0, 4, |data| put(data, 0, color)))
        .map_or_else(|e| e, |_| STATUS_OK)
}

fn rect_words(rect: GpRectF) -> [u32; 4] {
    [rect.x, rect.y, rect.width, rect.height].map(f32::to_bits)
}

fn clip_rect(rect: &crate::misc::gdi32::GdiRect) -> GpRectF {
    GpRectF {
        x: rect.left as f32,
        y: rect.top as f32,
        width: (rect.right as i64 - rect.left as i64) as f32,
        height: (rect.bottom as i64 - rect.top as i64) as f32,
    }
}

fn fits_short(v: f32) -> bool {
    v == v as i16 as f32
}

fn short_pair(x: f32, y: f32) -> u32 {
    x as i16 as u16 as u32 | ((y as i16 as u16 as u32) << 16)
}

struct EncodedPath<'a> {
    entries: &'a [geometry::Vertex],
    short: bool,
}

impl<'a> EncodedPath<'a> {
    fn new(path: &'a geometry::PathData) -> Recorded<Self> {
        let entries = &path.entries;
        if entries.len() > MAX_VERTICES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        if entries.is_empty()
            || entries
                .iter()
                .any(|v| !v.point.x.is_finite() || !v.point.y.is_finite())
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let short = entries
            .iter()
            .all(|v| fits_short(v.point.x) && fits_short(v.point.y));
        Ok(Self { entries, short })
    }

    fn size(&self) -> usize {
        let entry_size = if self.short { 5 } else { 9 };
        (12 + entry_size * self.entries.len() + 3) & !3
    }

    fn write(&self, data: &mut [u8]) {
        let n = self.entries.len();
        let pitch = if self.short { 4 } else { 8 };
        let offset = 12 + n * pitch;
        words(
            data,
            &[
                GRAPHICS_VERSION,
                n as u32,
                if self.short { 0x4000 } else { 0 },
            ],
        );
        for (i, v) in self.entries.iter().enumerate() {
            let point = 12 + i * pitch;
            if self.short {
                put(data, point, short_pair(v.point.x, v.point.y));
            } else {
                words(
                    &mut data[point..],
                    &[v.point.x.to_bits(), v.point.y.to_bits()],
                );
            }
            data[offset + i] = v.kind;
        }
    }
}

// BrushDataPresetColors and BrushDataBlendFactorsH are mutually exclusive
// (MS-EMFPLUS 2.2.2.29 and 2.2.2.30). Both arrays can be set on a GDI+
// brush. Compose each linear factor segment with its crossed color stops,
// including descending segments, clamped ends and hard transitions.
fn compose_ramp(
    factors: &[(f32, f32)],
    colors: &[(f32, u32)],
    gamma: bool,
) -> Recorded<Vec<(f32, u32)>> {
    let color = |t: f32| {
        let t = t.clamp(0., 1.);
        let right = colors
            .partition_point(|&(p, _)| p < t)
            .clamp(1, colors.len() - 1);
        let (lo, a) = colors[right - 1];
        let (hi, b) = colors[right];
        if t == lo || hi == lo {
            a
        } else if t == hi {
            b
        } else {
            blend::blend_colors(a, b, (t - lo) / (hi - lo), gamma)
        }
    };
    let mut result = Vec::new();
    let mut push = |x, c| {
        if result.last() != Some(&(x, c)) {
            if result.len() == MAX_VERTICES {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            result.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
            result.push((x, c));
        }
        Ok(())
    };
    push(factors[0].0, color(factors[0].1))?;
    // Bound work independently of the result length. Repeated color stops
    // could otherwise make two small input tables quadratic to compose.
    let mut budget = 4 * MAX_VERTICES;
    for pair in factors.windows(2) {
        let (x0, a) = pair[0];
        let (x1, b) = pair[1];
        if x1 > x0 && a != b {
            let first = colors.partition_point(|&(p, _)| p < a.min(b));
            let end = colors.partition_point(|&(p, _)| p <= a.max(b));
            budget = budget
                .checked_sub(end - first)
                .ok_or(STATUS_OUT_OF_MEMORY)?;
            for i in 0..end - first {
                let (t, c) = colors[if a < b { first + i } else { end - 1 - i }];
                let u = (t as f64 - a as f64) / (b as f64 - a as f64);
                push((x0 as f64 + u * (x1 as f64 - x0 as f64)) as f32, c)?;
            }
        }
        push(x1, color(b))?;
    }
    Ok(result)
}

enum Ramp<'a> {
    None,
    Preset(std::borrow::Cow<'a, [(f32, u32)]>),
    Factors(&'a [(f32, f32)]),
}

impl<'a> Ramp<'a> {
    fn new(blend: &'a Blend, gamma: bool) -> Recorded<Self> {
        let (factors, colors) = blend.components();
        if factors.len() > MAX_VERTICES || colors.len() > MAX_VERTICES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        Ok(if factors.len() > 1 && colors.len() > 1 {
            Self::Preset(compose_ramp(factors, colors, gamma)?.into())
        } else if colors.len() >= 2 {
            Self::Preset(colors.into())
        } else if factors.len() >= 2 {
            Self::Factors(factors)
        } else {
            Self::None
        })
    }
    fn flags(&self) -> u32 {
        match self {
            Self::None => 0,
            Self::Preset(_) => 4,
            Self::Factors(_) => 8,
        }
    }
    fn size(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Preset(s) => 4 + 8 * s.len(),
            Self::Factors(s) => 4 + 8 * s.len(),
        }
    }
    fn write(&self, data: &mut [u8]) {
        fn write<T: Copy>(bytes: &mut [u8], stops: &[(f32, T)], encode: impl Fn(T) -> u32) {
            put(bytes, 0, stops.len() as u32);
            for (i, &(position, value)) in stops.iter().enumerate() {
                put(bytes, 4 + 4 * i, position.to_bits());
                put(bytes, 4 + 4 * (stops.len() + i), encode(value));
            }
        }
        match self {
            Self::None => {}
            Self::Preset(stops) => write(data, stops, |color| color),
            Self::Factors(stops) => write(data, stops, f32::to_bits),
        }
    }
}

impl Recorder {
    // MS-EMFPLUS 2.3.5.1. Each non-final object record carries a copy of
    // TotalObjectSize. Split large images instead of rejecting common 4096²
    // textures whose pixel bytes already fill the per-record budget.
    fn object_data<const LIMIT: usize>(
        &mut self,
        tag: u16,
        len: usize,
        encode: impl FnOnce(&mut [u8]),
    ) -> Recorded<()> {
        const {
            assert!(LIMIT > 4 && LIMIT <= MAX_RECORD && LIMIT & 3 == 0);
        }
        if len <= LIMIT {
            return self.record(0x4008, tag, len, encode);
        }
        if len > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let chunk = LIMIT - 4;
        let continued = (len - LIMIT).div_ceil(chunk);
        let prefix = continued * (PLUS_RECORD_BYTES + 4) + PLUS_RECORD_BYTES;
        let total = prefix + ((len + 3) & !3);
        let start = self.bytes.len();
        let tail = PLUS_RECORD_BYTES + EMR_EOF_BYTES;
        if start + total + tail > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.bytes
            .try_reserve_exact(total + tail)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.bytes.resize(start + total, 0);
        let output = &mut self.bytes[start..];
        // Encode once, directly in the final storage. Shift complete chunks
        // left into their records. The final chunk is already in position.
        encode(&mut output[prefix..prefix + len]);
        let stride = PLUS_RECORD_BYTES + LIMIT;
        for i in 0..continued {
            let src = prefix + i * chunk;
            let dest = i * stride;
            output.copy_within(src..src + chunk, dest + PLUS_RECORD_BYTES + 4);
            let part = &mut output[dest..dest + stride];
            record_header(part, 0x4008, 0x8000 | tag, LIMIT);
            put(part, PLUS_RECORD_BYTES, len as u32);
        }
        let end = &mut output[continued * stride..];
        record_header(end, 0x4008, tag, len - continued * chunk);
        self.records += continued as u32 + 1;
        Ok(())
    }

    fn object(&mut self, kind: u16, len: usize, encode: impl FnOnce(&mut [u8])) -> Recorded<u16> {
        let id = self.next_object;
        self.object_data::<MAX_RECORD>((kind << 8) | id, len, encode)?;
        self.next_object = (id + 1) % 64;
        Ok(id)
    }

    fn path(&mut self, path: &geometry::PathData) -> Recorded<u16> {
        let path = EncodedPath::new(path)?;
        self.object(3, path.size(), |data| path.write(data))
    }

    // Drawing enters this module after transformation into device pixels.
    // Serialize the effective state at the same boundary, including changes
    // made by restoring a saved container between two drawing operations.
    // Playback inherits the destination's interpolation hint until the first
    // SetInterpolationMode record. Emit even a default bilinear mode before
    // an image or texture so a receiver using nearest-neighbor cannot change
    // a converted HALFTONE transfer. Subsequent changes go through sync.
    fn interpolation(&mut self, mode: i32) -> Recorded<()> {
        if !self.interpolation_recorded || self.state.interpolation_mode != mode {
            self.record(0x4021, mode as u16, 0, |_| {})?;
            self.interpolation_recorded = true;
        }
        Ok(())
    }

    fn sync(&mut self, state: &state::GraphicsState) -> Recorded<()> {
        let same_clip = match (&self.state.clip, &state.clip) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same_clip {
            match &state.clip {
                None => self.record(0x4031, 0, 0, |_| {})?,
                Some(clip) if clip.rects.len() <= 1 => {
                    let rect = clip.rects.first().map(clip_rect).unwrap_or_default();
                    self.record(0x4032, 0, 16, |bytes| words(bytes, &rect_words(rect)))?;
                }
                Some(clip) => {
                    // GDI regions have disjoint, banded rectangles. Even-odd
                    // path fill therefore gives exactly their union.
                    let mut path = geometry::PathData::new(0);
                    if clip.rects.len() > MAX_VERTICES / 4 {
                        return Err(STATUS_OUT_OF_MEMORY);
                    }
                    path.reserve(
                        clip.rects
                            .len()
                            .checked_mul(4)
                            .ok_or(STATUS_OUT_OF_MEMORY)?,
                    )?;
                    for rect in &clip.rects {
                        let result = path.add_rect(clip_rect(rect));
                        if result != STATUS_OK {
                            return Err(result);
                        }
                    }
                    let id = self.path(&path)?;
                    self.record(0x4033, id, 0, |_| {})?;
                }
            }
        }
        if state.origin != self.state.origin {
            self.record(0x401d, 0, 8, |bytes| {
                words(bytes, &[state.origin.0 as u32, state.origin.1 as u32])
            })?;
        }
        if state.smoothing_mode != self.state.smoothing_mode {
            let mode = state.smoothing_mode;
            let flags = (mode as u16) << 1 | u16::from(!matches!(mode, 0 | 1 | 3));
            self.record(0x401e, flags, 0, |_| {})?;
        }
        if state.text_hint != self.state.text_hint {
            self.record(0x401f, state.text_hint as u16, 0, |_| {})?;
        }
        if state.text_contrast != self.state.text_contrast {
            if state.text_contrast > 0x0fff {
                return Err(STATUS_INVALID_PARAMETER);
            }
            self.record(0x4020, state.text_contrast as u16, 0, |_| {})?;
        }
        if state.interpolation_mode != self.state.interpolation_mode {
            self.interpolation(state.interpolation_mode)?;
        }
        if state.pixel_offset != self.state.pixel_offset {
            if !(-1..=255).contains(&state.pixel_offset) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            self.record(0x4022, state.pixel_offset as u16, 0, |_| {})?;
        }
        if state.compositing_mode != self.state.compositing_mode {
            self.record(0x4023, state.compositing_mode as u16, 0, |_| {})?;
        }
        if state.quality != self.state.quality {
            if !(-1..=255).contains(&state.quality) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            self.record(0x4024, state.quality as u16, 0, |_| {})?;
        }
        self.state = state.clone();
        Ok(())
    }

    // Solid colors occupy the BrushID field directly when S is set.
    // Coordinate-dependent brush matrices include the device transform
    // for device-space geometry. Native string records keep a world matrix.
    fn brush(
        &mut self,
        g: &GpGraphicsObj,
        brush: &GpBrushObj,
        device_space: bool,
        footprint: Footprint,
    ) -> Recorded<(u16, u32)> {
        let _ = brush.sampler(g)?;
        let transform = |m| {
            let device = if device_space {
                matrix_multiply(&m, &g.device_transform())
            } else {
                m
            };
            if device.iter().all(|n| n.is_finite()) {
                Ok(device)
            } else {
                Err(STATUS_INVALID_PARAMETER)
            }
        };
        let id = match brush {
            GpBrushObj::Solid(c) => return Ok((0x8000, *c)),
            GpBrushObj::Hatch(hatch) => {
                let [style, fg, bg] = hatch.components();
                self.object(1, 20, |data| {
                    words(data, &[GRAPHICS_VERSION, 1, style, fg, bg])
                })?
            }
            GpBrushObj::Texture(texture) => {
                self.interpolation(g.interpolation_mode)?;
                let (w, h, pixels, wrap, m) = texture.recording_components();
                let outside = texture.recording_outside();
                let [l, t, right, bottom] = if outside != 0 {
                    let Some(padding) = footprint.texture_padding(g, m, w, h)? else {
                        return Ok((0x8000, outside));
                    };
                    padding
                } else {
                    [0; 4]
                };
                bitmap_size(w, h, pixels)?;
                let (width, height) = (w + l + right, h + t + bottom);
                let size = bitmap_bytes(width, height)?;
                let mut translated = m;
                (translated[4], translated[5]) = matrix_transform_pt(&m, -(l as f32), -(t as f32));
                let matrix = transform(translated)?;
                self.object(1, 40 + size, |data| {
                    words(data, &[GRAPHICS_VERSION, 2, 2, wrap]);
                    words(&mut data[16..], &matrix.map(f32::to_bits));
                    if width == w && height == h {
                        bitmap(&mut data[40..], w, h, pixels);
                    } else {
                        bitmap_header(&mut data[40..], width, height);
                        let rows = &mut data[68..];
                        for pixel in rows.chunks_exact_mut(4) {
                            pixel.copy_from_slice(&outside.to_le_bytes());
                        }
                        for (row, source) in pixels.chunks_exact(w as usize).enumerate() {
                            let start = (row + t as usize) * width as usize + l as usize;
                            words(&mut rows[start * 4..], source);
                        }
                    }
                })?
            }
            GpBrushObj::Line(line) => {
                let (rect, [a, b], wrap, gamma, m, blend) = line.components();
                let matrix = transform(m)?;
                let ramp = Ramp::new(blend, gamma != 0)?;
                let flags = 2 | ramp.flags() | if gamma != 0 { 0x80 } else { 0 };
                self.object(1, 72 + ramp.size(), |data| {
                    words(data, &[GRAPHICS_VERSION, 4, flags, wrap]);
                    words(&mut data[16..], &rect_words(rect));
                    words(&mut data[32..], &[a, b, 0, 0]);
                    words(&mut data[48..], &matrix.map(f32::to_bits));
                    ramp.write(&mut data[72..]);
                })?
            }
            GpBrushObj::Gradient(gradient) => {
                let grad = gradient.components();
                let matrix = transform(grad.transform)?;
                let ramp = Ramp::new(grad.blend, grad.gamma != 0)?;
                let path = EncodedPath::new(grad.path)?;
                let n = grad.surround.len();
                if n > MAX_VERTICES {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                if n == 0 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                // Match Gradient::focus_radius. A GDI+ setter can retain
                // out-of-range values, whereas EMF+ requires effective scales.
                let focus = [grad.focus.x, grad.focus.y].map(|v| v.clamp(0., 1.));
                let with_focus = focus != [0., 0.];
                let flags = 3
                    | ramp.flags()
                    | if grad.gamma != 0 { 0x80 } else { 0 }
                    | if with_focus { 0x40 } else { 0 };
                let path_start = 36 + 4 * n;
                let transform_start = path_start + path.size();
                let ramp_start = transform_start + 24;
                let focus_start = ramp_start + ramp.size();
                self.object(1, focus_start + if with_focus { 12 } else { 0 }, |data| {
                    words(
                        data,
                        &[
                            GRAPHICS_VERSION,
                            3,
                            flags,
                            grad.wrap,
                            grad.color,
                            grad.center.x.to_bits(),
                            grad.center.y.to_bits(),
                            n as u32,
                        ],
                    );
                    words(&mut data[32..], grad.surround);
                    put(data, path_start - 4, path.size() as u32);
                    path.write(&mut data[path_start..transform_start]);
                    words(&mut data[transform_start..], &matrix.map(f32::to_bits));
                    ramp.write(&mut data[ramp_start..focus_start]);
                    if with_focus {
                        words(
                            &mut data[focus_start..],
                            &[2, focus[0].to_bits(), focus[1].to_bits()],
                        );
                    }
                })?
            }
        };
        Ok((0, id as u32))
    }
}

#[derive(Default)]
struct Footprint(Option<[f32; 4]>);

impl Footprint {
    fn include(&mut self, x: f32, y: f32) {
        let [l, t, r, b] = self.0.unwrap_or([x, y, x, y]);
        self.0 = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
    }

    // EmfPlusTextureBrush stores WrapMode but has no field for the custom
    // outside color accepted by GdipCreateTextureIA. Cover the actual draw
    // with that color in source coordinates. Keep the original texel origin
    // fixed by applying the opposite translation to the serialized matrix.
    fn texture_padding(
        self,
        g: &GpGraphicsObj,
        mut texture: [f32; 6],
        w: u32,
        h: u32,
    ) -> Recorded<Option<[u32; 4]>> {
        let Some([mut l, mut t, mut r, mut b]) = self.0 else {
            return Ok(None);
        };
        // Include the device pixel straddling each edge. A materialized clip
        // is in those same device coordinates and may bound a very large fill.
        l -= 1.;
        t -= 1.;
        r += 1.;
        b += 1.;
        if let Some(clip) = &g.clip {
            l = l.max(clip.extents.left as f32);
            t = t.max(clip.extents.top as f32);
            r = r.min(clip.extents.right as f32);
            b = b.min(clip.extents.bottom as f32);
            if l >= r || t >= b {
                return Ok(None);
            }
        }
        let mut world = g.device_transform();
        if !matrix_invert_arr(&mut world) || !matrix_invert_arr(&mut texture) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut source = Self::default();
        for x in [l, r] {
            for y in [t, b] {
                let (x, y) = matrix_transform_pt(&world, x, y);
                let (x, y) = matrix_transform_pt(&texture, x, y);
                if !x.is_finite() || !y.is_finite() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                source.include(x, y);
            }
        }
        let Some([x, y, right, bottom]) = source.0 else {
            return Ok(None);
        };
        // Bilinear interpolation reads adjacent integer texels even on a
        // fractional boundary. A wholly exterior sample range is constant.
        if right < -1. || bottom < -1. || x >= w as f32 || y >= h as f32 {
            return Ok(None);
        }
        let pad = [-x, -y, right - w as f32 + 2., bottom - h as f32 + 2.]
            .map(|v| v.ceil().max(0.) as u32);
        if pad.iter().any(|n| *n > MAX_IMAGE_DIM) {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        Ok(Some(pad))
    }
}

fn bitmap_size(w: u32, h: u32, pixels: &[u32]) -> Recorded<usize> {
    if w == 0 || h == 0 || (w as usize).checked_mul(h as usize) != Some(pixels.len()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    bitmap_bytes(w, h)
}

fn bitmap_bytes(w: u32, h: u32) -> Recorded<usize> {
    let len = w as usize * h as usize;
    if w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM || len > MAX_OWNED_BYTES / 4 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    Ok(28 + len * 4)
}

fn bitmap(data: &mut [u8], w: u32, h: u32, pixels: &[u32]) {
    bitmap_header(data, w, h);
    words(&mut data[28..], pixels);
}

fn bitmap_header(data: &mut [u8], w: u32, h: u32) {
    // EmfPlusImage followed by EmfPlusBitmap and top-down straight ARGB rows.
    words(
        data,
        &[
            GRAPHICS_VERSION,
            1,
            w,
            h,
            w * 4,
            PIXEL_FORMAT_32BPP_ARGB as u32,
            0,
        ],
    );
}

pub(super) fn fill_rect(g: &GpGraphicsObj, brush: &GpBrushObj, rect: GpRectF) -> GpStatus {
    let m = g.device_transform();
    if m[1] != 0. || m[2] != 0. {
        let mut path = geometry::PathData::new(0);
        let status = path.add_rect(rect);
        if status != STATUS_OK {
            return status;
        }
        path.transform(&m);
        return fill_path(g, brush, &path).map_or_else(|e| e, |_| STATUS_OK);
    }
    with_recorder(g, |r| {
        let (x, y) = matrix_transform_pt(&m, rect.x, rect.y);
        let (right, bottom) = matrix_transform_pt(&m, rect.x + rect.width, rect.y + rect.height);
        r.adjust_frame(x, y)?;
        r.adjust_frame(right, bottom)?;
        let [x, y, w, h] = [
            x.min(right),
            y.min(bottom),
            (right - x).abs(),
            (bottom - y).abs(),
        ];
        if !w.is_finite() || !h.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let (flags, brush_id) = r.brush(g, brush, true, Footprint(Some([x, y, x + w, y + h])))?;
        if [x, y, w, h].into_iter().all(fits_short) {
            r.record(0x400a, flags | 0x4000, 16, |data| {
                words(data, &[brush_id, 1, short_pair(x, y), short_pair(w, h)])
            })
        } else {
            r.record(0x400a, flags, 24, |data| {
                words(data, &[brush_id, 1]);
                words(&mut data[8..], &[x, y, w, h].map(f32::to_bits));
            })
        }
    })
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub(super) fn fill_path(
    g: &GpGraphicsObj,
    brush: &GpBrushObj,
    path: &geometry::PathData,
) -> Recorded<()> {
    // EmfPlusPath uses even-odd fill. The widened strips of a pen overlap
    // by design, so writing their raw points as alternate contours would
    // punch holes in joins and caps.
    let alternate;
    let path = if path.fill != 0 {
        alternate = outline::alternate_contours(path)?;
        &alternate
    } else {
        path
    };
    if path.entries.len() < 3 {
        return Ok(());
    }
    with_recorder(g, |r| {
        let mut footprint = Footprint::default();
        for vertex in &path.entries {
            r.adjust_frame(vertex.point.x, vertex.point.y)?;
            footprint.include(vertex.point.x, vertex.point.y);
        }
        let (flags, brush_id) = r.brush(g, brush, true, footprint)?;
        let id = r.path(path)?;
        r.record(0x4014, flags | id, 4, |data| put(data, 0, brush_id))
    })
}

pub(super) fn draw_image(
    g: &GpGraphicsObj,
    sw: u32,
    sh: u32,
    src_pixels: &[u32],
    dstx: f32,
    dsty: f32,
    dstw: f32,
    dsth: f32,
    srcx: f32,
    srcy: f32,
    srcw: f32,
    srch: f32,
    effects: Option<&attributes::Effects>,
) -> GpStatus {
    let m = g.device_transform();
    let points = [
        matrix_transform_pt(&m, dstx, dsty),
        matrix_transform_pt(&m, dstx + dstw, dsty),
        matrix_transform_pt(&m, dstx, dsty + dsth),
    ];
    let src = GpRectF {
        x: srcx,
        y: srcy,
        width: srcw,
        height: srch,
    };
    image_points(g, sw, sh, src_pixels, points, src, effects)
}

pub(super) fn image_points(
    g: &GpGraphicsObj,
    width: u32,
    height: u32,
    pixels: &[u32],
    points: [(f32, f32); 3],
    src: GpRectF,
    effects: Option<&attributes::Effects>,
) -> GpStatus {
    with_recorder(g, |r| {
        r.interpolation(g.interpolation_mode)?;
        let len = bitmap_size(width, height, pixels)?;
        if ![src.x, src.y, src.width, src.height]
            .into_iter()
            .all(f32::is_finite)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for (x, y) in points {
            r.adjust_frame(x, y)?;
        }
        let [(ax, ay), (bx, by), (cx, cy)] = points;
        r.adjust_frame(bx + (cx - ax), by + (cy - ay))?;
        // Pixel color adjustments were applied before creating this snapshot.
        // Wrap and clamp act on source coordinates, so preserve those in a
        // real ImageAttributes object for interpolation and edge samples.
        let attrs = if let Some(e) = effects {
            let outside = if e.wrap == 4 {
                e.sample(pixels, width, height, -1, -1)
            } else {
                0
            };
            r.object(8, 24, |data| {
                words(data, &[GRAPHICS_VERSION, 0, e.wrap, outside, 0, 0])
            })? as u32
        } else {
            u32::MAX
        };
        let id = r.object(5, len, |data| bitmap(data, width, height, pixels))?;
        r.record(0x401b, id, 52, |data| {
            words(data, &[attrs, UNIT_PIXEL]);
            words(&mut data[8..], &rect_words(src));
            put(data, 24, 3);
            words(&mut data[28..], &[ax, ay, bx, by, cx, cy].map(f32::to_bits));
        })
    })
    .map_or_else(|e| e, |_| STATUS_OK)
}

pub(super) enum TextRecord<'a> {
    String {
        units: &'a [u16],
        rect: GpRectF,
        format: Option<&'a text::Format>,
    },
    Driver {
        units: &'a [u16],
        positions: &'a [GpPointF],
        flags: i32,
        matrix: [f32; 6],
    },
}

fn utf16(bytes: &mut [u8], units: &[u16]) {
    for (out, &unit) in bytes.chunks_exact_mut(2).zip(units) {
        out.copy_from_slice(&unit.to_le_bytes());
    }
}

impl Recorder {
    fn font(&mut self, name: &str, size: f32, style: i32, unit: u32) -> Recorded<u16> {
        let count = name.encode_utf16().count();
        if count == 0 || count > 1024 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.object(6, (24 + 2 * count + 3) & !3, |bytes| {
            words(
                bytes,
                &[
                    GRAPHICS_VERSION,
                    size.to_bits(),
                    unit,
                    style as u32,
                    0,
                    count as u32,
                ],
            );
            for (out, u) in bytes[24..].chunks_exact_mut(2).zip(name.encode_utf16()) {
                out.copy_from_slice(&u.to_le_bytes());
            }
        })
    }

    fn string_format(&mut self, f: &text::Format) -> Recorded<u16> {
        if f.tabs.len() > MAX_VERTICES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        if f.ranges.len() > text::MAX_RANGES
            || !(0..=2).contains(&f.align)
            || !(0..=2).contains(&f.line_align)
            || !(0..=5).contains(&f.trimming)
            || !(0..=3).contains(&f.digit_substitution)
            || !f.first_tab.is_finite()
            || f.tabs.iter().any(|t| !t.is_finite())
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // EmfPlusStringFormat has no generic-typographic bit. Its margins
        // and tracking distinguish the two GDI+ layout presets.
        let (margin, tracking): (f32, f32) = if f.typographic {
            (0., 1.)
        } else {
            (1. / 6., 1.03)
        };
        let count = f.tabs.len();
        self.object(7, 60 + 4 * count + 8 * f.ranges.len(), |bytes| {
            words(
                bytes,
                &[
                    GRAPHICS_VERSION,
                    f.flags as u32,
                    u32::from(f.language),
                    f.align as u32,
                    f.line_align as u32,
                    f.digit_substitution as u32,
                    u32::from(f.digit_language),
                    f.first_tab.to_bits(),
                    f.hotkey as u32,
                    margin.to_bits(),
                    margin.to_bits(),
                    tracking.to_bits(),
                    f.trimming as u32,
                    count as u32,
                    f.ranges.len() as u32,
                ],
            );
            for (i, tab) in f.tabs.iter().enumerate() {
                put(bytes, 60 + 4 * i, tab.to_bits());
            }
            for (i, range) in f.ranges.iter().enumerate() {
                words(
                    &mut bytes[60 + 4 * count + 8 * i..],
                    &[range[0] as u32, range[1] as u32],
                );
            }
        })
    }
}

// Keep native text and glyph indices available to EMF+ consumers rather
// than freezing the destination scale, font smoothing or background color.
pub(super) fn draw_text(
    g: &GpGraphicsObj,
    brush: &GpBrushObj,
    font: Handle,
    em_size: f32,
    bounds: GpRectF,
    content: TextRecord<'_>,
) -> Recorded<()> {
    let (name, mut size, style, mut unit) = fonts::recording_font(font)?;
    let world = g.device_transform();
    if !world.iter().all(|f| f.is_finite()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // Device-space records already include the page transform. Compensate
    // physical fonts when combining that transform with the world matrix.
    if !matches!(unit, 0 | UNIT_PIXEL)
        && (!matches!(g.page_unit, 1 | UNIT_PIXEL)
            || (g.page_unit == UNIT_PIXEL && g.page_scale != 1.0))
    {
        size = em_size;
        unit = UNIT_PIXEL;
    }
    with_recorder(g, |r| {
        let mut footprint = Footprint::default();
        if bounds.width > 0. && bounds.height > 0. {
            for x in [bounds.x, bounds.x + bounds.width] {
                for y in [bounds.y, bounds.y + bounds.height] {
                    let (x, y) = matrix_transform_pt(&world, x, y);
                    r.adjust_frame(x, y)?;
                    footprint.include(x, y);
                }
            }
        }
        let font_id = r.font(&name, size, style, unit)?;
        let (inline, brush_id) = r.brush(g, brush, false, footprint)?;
        if world != MATRIX_IDENTITY {
            r.record(0x402a, 0, 24, |data| words(data, &world.map(f32::to_bits)))?;
        }
        match content {
            TextRecord::String {
                units,
                rect,
                format,
            } => {
                if units.len() > MAX_VERTICES {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                let format_id = match format {
                    None => u32::MAX,
                    Some(f) => r.string_format(f)? as u32,
                };
                r.record(
                    0x401c,
                    inline | font_id,
                    (28 + 2 * units.len() + 3) & !3,
                    |data| {
                        words(data, &[brush_id, format_id, units.len() as u32]);
                        words(&mut data[12..], &rect_words(rect));
                        utf16(&mut data[28..], units);
                    },
                )?;
            }
            TextRecord::Driver {
                units,
                positions,
                flags,
                matrix,
            } => {
                let n = units.len();
                if n > MAX_VERTICES {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                if flags & !15 != 0
                    || n == 0
                    || positions.len() != n
                    || positions
                        .iter()
                        .any(|p| !p.x.is_finite() || !p.y.is_finite())
                {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let has_matrix = matrix != MATRIX_IDENTITY;
                let len = 16 + 10 * n + if has_matrix { 24 } else { 0 };
                r.record(0x4036, inline | font_id, (len + 3) & !3, |data| {
                    words(
                        data,
                        &[brush_id, flags as u32, u32::from(has_matrix), n as u32],
                    );
                    utf16(&mut data[16..], units);
                    for (i, p) in positions.iter().enumerate() {
                        // For odd glyph counts, the first PointF is only
                        // two-byte aligned in the serialized record.
                        words(
                            &mut data[16 + 2 * n + 8 * i..],
                            &[p.x.to_bits(), p.y.to_bits()],
                        );
                    }
                    if has_matrix {
                        words(&mut data[16 + 10 * n..], &matrix.map(f32::to_bits));
                    }
                })?;
            }
        }
        if world != MATRIX_IDENTITY {
            r.record(0x402b, 0, 0, |_| {})?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{CreateCompatibleDC, DeleteDC};
    use std::ptr::{null, null_mut};

    unsafe fn start() -> (usize, usize) {
        let mut token = 0;
        let input = [1u32, 0, 0, 0, 0, 0];
        assert_eq!(
            GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()),
            STATUS_OK
        );
        let dc = CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        (token, dc)
    }

    #[test]
    fn invalid_inputs_leave_the_output_untouched() {
        unsafe {
            let (token, dc) = start();
            let old = 0x4711usize as Handle;
            let mut out = old;
            let rect = GpRectF {
                x: 0.,
                y: 0.,
                width: 50.,
                height: 40.,
            };
            for (hdc, kind, unit) in [(0, 4, 2), (dc, 1, 2), (dc, 6, 2), (dc, 4, 0), (dc, 4, 8)] {
                assert_eq!(
                    GdipRecordMetafile(hdc, kind, &rect, unit, null(), &mut out),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(out, old);
            }
            assert_eq!(
                GdipRecordMetafileStream(null_mut(), dc, 4, &rect, 2, null(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            let table = [0usize; 5];
            let mut vtable = table.as_ptr();
            let stream = std::ptr::from_mut(&mut vtable).cast();
            assert_eq!(
                GdipRecordMetafileStream(stream, dc, 4, &rect, 2, null(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, old);
            let invalid = GpRectF {
                x: f32::INFINITY,
                ..rect
            };
            assert_eq!(
                GdipRecordMetafile(dc, 4, &invalid, 2, null(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipRecordMetafile(dc, 4, &rect, 2, null(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out, old);
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn record_and_play_preserves_unaligned_frame_comment_clip_and_pixels() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 48,
                height: 32,
            };
            let desc: Vec<u16> = "recording test\0".encode_utf16().collect();
            let mut rect_bytes = [0u8; 17];
            let unaligned = rect_bytes.as_mut_ptr().add(1).cast::<GpRect>();
            unaligned.write_unaligned(frame);
            let mut handle_bytes = [0u8; 9];
            let out = handle_bytes.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipRecordMetafileI(dc, 4, unaligned, 2, desc.as_ptr(), out),
                STATUS_OK
            );
            let meta = out.read_unaligned();
            DeleteDC(dc);
            let (mut g, mut second, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
            assert_eq!(
                GdipGetImageGraphicsContext(meta, &mut second),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipComment(g, 1, null()), STATUS_INVALID_PARAMETER);
            let mut bytes = [11u8, 22, 33, 44, 55];
            assert_eq!(GdipComment(g, 5, bytes.as_ptr()), STATUS_OK);
            bytes.fill(0);
            assert_eq!(GdipGraphicsClear(g, 0xff01_0203), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xffab_cdef, &mut brush), STATUS_OK);
            assert_eq!(GdipSetClipRectI(g, 4, 4, 10, 11, 0), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 1, 2, 30, 21), STATUS_OK);
            assert_eq!(GdipResetClip(g), STATUS_OK);
            let pts = [
                GpPoint { x: 23, y: 4 },
                GpPoint { x: 41, y: 4 },
                GpPoint { x: 23, y: 24 },
            ];
            assert_eq!(GdipFillPolygonI(g, brush, pts.as_ptr(), 3, 0), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(
                GdipGetImageGraphicsContext(meta, &mut second),
                STATUS_INVALID_PARAMETER
            );
            let finalized = metafile::get(meta).unwrap();
            let mut records = Vec::new();
            assert_eq!(
                finalized.visit(|kind, flags, data| {
                    records.push((kind, flags, data.to_vec()));
                    true
                }),
                STATUS_OK
            );
            assert_eq!(records.first().unwrap().0, 1);
            assert_eq!(records[1].0, 0x4001);
            assert_eq!(records[2], (0x4003, 0, vec![11, 22, 33, 44, 55]));
            assert_eq!(records[records.len() - 2].0, 0x4002);
            assert_eq!(records.last().unwrap().0, 14);
            assert!(records.iter().any(|r| r.0 == 0x400a && r.1 == 0xc000));
            assert!(records.iter().any(|r| r.0 == 0x4014));
            let mut target = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    48,
                    32,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut target
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(target, &mut g), STATUS_OK);
            assert_eq!(GdipComment(g, 5, bytes.as_ptr()), STATUS_INVALID_PARAMETER);
            let points = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 48., y: 0. },
                GpPointF { x: 0., y: 32. },
            ];
            assert_eq!(
                enumerate::draw(g, meta, points, frame.into(), 2, null()),
                STATUS_OK
            );
            for (x, y, color) in [
                (1, 2, 0xff01_0203),
                (8, 8, 0xffab_cdef),
                (26, 7, 0xffab_cdef),
                (40, 19, 0xff01_0203),
            ] {
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(target, x, y, &mut pixel), STATUS_OK);
                assert_eq!(pixel, color, "pixel {x} {y}");
            }
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(target), STATUS_OK);
            assert_eq!(GdipDisposeImage(meta), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn stream_retains_one_reference_until_close_or_abandonment() {
        unsafe {
            let (token, dc) = start();
            for active in [false, true] {
                let (mut stream, mut meta, mut g) = (null_mut(), null_mut(), null_mut());
                assert_eq!(
                    crate::misc::ole32::CreateStreamOnHGlobal(null_mut(), 1, &mut stream),
                    0
                );
                assert_eq!(
                    GdipRecordMetafileStreamI(stream, dc, 4, null(), 2, null(), &mut meta),
                    STATUS_OK
                );
                assert_eq!(crate::com::com_call_add_ref(stream), 3);
                assert_eq!(crate::com::com_call_release(stream), 2);
                if active {
                    assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
                }
                assert_eq!(GdipDisposeImage(meta), STATUS_OK);
                if active {
                    assert_ne!(GdipGraphicsClear(g, 0xff33_4455), STATUS_OK);
                    assert_ne!(GdipDeleteGraphics(g), STATUS_OK);
                }
                assert_eq!(crate::com::com_call_release(stream), 0);
            }

            let (mut stream, mut meta, mut loaded, mut g) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(
                crate::misc::ole32::CreateStreamOnHGlobal(null_mut(), 1, &mut stream),
                0
            );
            assert_eq!(
                GdipRecordMetafileStream(stream, dc, 4, null(), 2, null(), &mut meta),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
            let mut brush = null_mut();
            assert_eq!(GdipCreateSolidFill(0xff00_ff00, &mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, -4, 13, 36, 27), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            let raw = streams::read_stream(stream).unwrap();
            let original = metafile::get(meta).unwrap();
            assert_eq!(raw.as_slice(), original.enhanced().unwrap().as_slice());
            let b = original.bounds;
            for (v, expected) in [(b.x, -4.), (b.y, 13.), (b.width, 36.), (b.height, 27.)] {
                assert!((v - expected).abs() < 0.5, "unexpected frame {b:?}");
            }
            assert_eq!(
                metafile::GdipCreateMetafileFromStream(stream, &mut loaded),
                STATUS_OK
            );
            assert_eq!(metafile::get(loaded).unwrap().bounds, b);
            assert_eq!(crate::com::com_call_release(stream), 0);
            assert_eq!(GdipDisposeImage(meta), STATUS_OK);
            assert_eq!(GdipDisposeImage(loaded), STATUS_OK);
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn stream_writes_can_reenter_and_fail_without_leaking_the_recording_reference() {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct Output {
            table: *const usize,
            refs: u32,
            writes: u32,
            mode: u32,
            graphics: Handle,
            file: Handle,
            reentered: bool,
            used: usize,
            bytes: [u8; 512],
        }
        // call_guest8's native fallback passes eight integer slots. No
        // references into the stream are live across nested GDI+ calls.
        unsafe extern "win64" fn retain(
            p: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let p = p as *mut Output;
            let mut s = p.read_unaligned();
            s.refs += 1;
            p.write_unaligned(s);
            s.refs as u64
        }
        unsafe extern "win64" fn release_ref(
            p: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let p = p as *mut Output;
            let mut s = p.read_unaligned();
            s.refs = s.refs.saturating_sub(1);
            p.write_unaligned(s);
            s.refs as u64
        }
        unsafe extern "win64" fn write(
            p: u64,
            src: u64,
            requested: u64,
            written: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let p = p as *mut Output;
            let mut s = p.read_unaligned();
            let mut hr = 0;
            let mut n = 0;
            if s.writes == 0 {
                let mut second = null_mut();
                s.reentered = GdipDeleteGraphics(s.graphics) == STATUS_INVALID_PARAMETER
                    && GdipGetImageGraphicsContext(s.file, &mut second) == STATUS_INVALID_PARAMETER
                    && (s.mode != 4 || GdipDisposeImage(s.file) == STATUS_OK);
            }
            s.writes += 1;
            match s.mode {
                1 => hr = 0x8007_000e, // E_OUTOFMEMORY
                2 => {}                // S_OK with zero progress
                3 => n = requested as usize + 1,
                _ => {
                    n = (requested as usize).min(17).min(s.bytes.len() - s.used);
                    std::ptr::copy_nonoverlapping(
                        src as *const u8,
                        s.bytes.as_mut_ptr().add(s.used),
                        n,
                    );
                    s.used += n;
                }
            }
            p.write_unaligned(s);
            (written as *mut u32).write_unaligned(n as u32);
            hr
        }
        unsafe {
            let (token, dc) = start();
            let table = [
                0,
                retain as *const () as usize,
                release_ref as *const () as usize,
                0,
                write as *const () as usize,
            ];
            let rect = GpRect {
                x: 0,
                y: 0,
                width: 8,
                height: 6,
            };
            for (mode, expected) in [
                (0, STATUS_OK),
                (1, STATUS_OUT_OF_MEMORY),
                (2, STATUS_GENERIC_ERROR),
                (3, STATUS_GENERIC_ERROR),
                (4, STATUS_INVALID_PARAMETER),
            ] {
                let mut state = Output {
                    table: table.as_ptr(),
                    refs: 1,
                    writes: 0,
                    mode,
                    graphics: null_mut(),
                    file: null_mut(),
                    reentered: false,
                    used: 0,
                    bytes: [0; 512],
                };
                let stream = std::ptr::addr_of_mut!(state).cast();
                let (mut file, mut g) = (null_mut(), null_mut());
                assert_eq!(
                    GdipRecordMetafileStreamI(stream, dc, 4, &rect, UNIT_PIXEL, null(), &mut file),
                    STATUS_OK
                );
                assert_eq!(state.refs, 2);
                assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
                assert_eq!(GdipGraphicsClear(g, 0xff44_5566), STATUS_OK);
                state.file = file;
                state.graphics = g;
                assert_eq!(GdipDeleteGraphics(g), expected);
                assert!(state.reentered);
                assert_eq!((state.file, state.graphics), (file, g));
                assert_eq!(state.refs, 1);
                if mode == 4 {
                    assert!(metafile::get(file).is_none());
                } else {
                    // Even on a stream error, the finalized in-memory copy
                    // remains complete and independently usable.
                    let bytes = metafile::get(file).unwrap().enhanced().unwrap();
                    if mode == 0 {
                        assert!(state.writes > 1);
                        assert_eq!(&state.bytes[..state.used], bytes.as_slice());
                    } else {
                        assert_eq!(state.writes, 1);
                    }
                    assert_eq!(GdipDisposeImage(file), STATUS_OK);
                    assert_eq!(state.refs, 1);
                }
            }
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn file_records_hold_a_real_enhanced_header_and_physical_frame() {
        unsafe {
            let (token, dc) = start();
            let tag = format!("gdip-record-{}-{token}", std::process::id());
            let dir = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&dir).unwrap();
            let guest = format!("M:\\{tag}");
            crate::path::add_mount(&guest, &dir);
            let desc = crate::strings::to_wide_z("physical frame");
            for integer in [true, false] {
                let leaf = if integer { "integer.emf" } else { "float.emf" };
                let name = crate::strings::to_wide_z(&format!("{guest}\\{leaf}"));
                let (mut meta, mut loaded, mut g) = (null_mut(), null_mut(), null_mut());
                let frame = GpRect {
                    x: -1,
                    y: 2,
                    width: 3,
                    height: 4,
                };
                let status = if integer {
                    GdipRecordMetafileFileNameI(
                        name.as_ptr(),
                        dc,
                        4,
                        &frame,
                        4,
                        desc.as_ptr(),
                        &mut meta,
                    )
                } else {
                    GdipRecordMetafileFileName(
                        name.as_ptr(),
                        dc,
                        4,
                        &frame.into(),
                        4,
                        desc.as_ptr(),
                        &mut meta,
                    )
                };
                assert_eq!(status, STATUS_OK);
                assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
                assert_eq!(GdipGraphicsClear(g, 0xff0a_0b0c), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                let raw = std::fs::read(dir.join(leaf)).unwrap();
                let get = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
                assert_eq!(get(0), 1);
                assert_eq!(
                    [24, 28, 32, 36].map(|i| get(i) as i32),
                    [-2540, 5080, 5080, 15240]
                );
                assert_eq!(get(40), 0x464d_4520);
                assert_eq!(get(48) as usize, raw.len());
                assert_eq!(get(52), 5);
                assert_eq!(get(60) as usize, desc.len() + 2);
                let start = get(64) as usize;
                assert_eq!(&raw[start..start + 4], b"p\0h\0");
                assert_eq!(get(raw.len() - 20), 14);
                assert_eq!(get(raw.len() - 4), 20);
                assert_eq!(
                    metafile::GdipCreateMetafileFromFile(name.as_ptr(), &mut loaded),
                    STATUS_OK
                );
                let reopened = metafile::get(loaded).unwrap();
                assert_eq!(reopened.kind, 4);
                assert_eq!(reopened.enhanced().unwrap().as_slice(), raw.as_slice());
                assert_eq!(GdipDisposeImage(meta), STATUS_OK);
                assert_eq!(GdipDisposeImage(loaded), STATUS_OK);
                std::fs::remove_file(dir.join(leaf)).unwrap();
            }
            std::fs::remove_dir(dir).unwrap();
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn bitmap_records_preserve_source_snapshot_and_destination_transform() {
        unsafe {
            let (token, dc) = start();
            let (mut src, mut dst, mut g, mut meta) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 32,
                height: 32,
            };
            assert_eq!(
                GdipCreateBitmapFromScan0(2, 2, 0, PIXEL_FORMAT_32BPP_ARGB, null_mut(), &mut src),
                STATUS_OK
            );
            let colors = [0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ff00];
            for (i, color) in colors.into_iter().enumerate() {
                assert_eq!(
                    GdipBitmapSetPixel(src, (i & 1) as i32, (i >> 1) as i32, color),
                    STATUS_OK
                );
            }
            assert_eq!(
                GdipRecordMetafileI(dc, 4, &frame, 2, null(), &mut meta),
                STATUS_OK
            );
            DeleteDC(dc);
            assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
            assert_eq!(GdipSetInterpolationMode(g, 5), STATUS_OK);
            assert_eq!(GdipDrawImageRectI(g, src, 4, 4, 24, 24), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromScan0(32, 32, 0, PIXEL_FORMAT_32BPP_ARGB, null_mut(), &mut dst),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut g), STATUS_OK);
            let points = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 32., y: 0. },
                GpPointF { x: 0., y: 32. },
            ];
            assert_eq!(
                enumerate::draw(g, meta, points, frame.into(), 2, null()),
                STATUS_OK
            );
            for (i, color) in colors.into_iter().enumerate() {
                let mut pixel = 0;
                let (x, y) = (7 + (i as i32 & 1) * 12, 7 + (i as i32 >> 1) * 12);
                assert_eq!(GdipBitmapGetPixel(dst, x, y, &mut pixel), STATUS_OK);
                assert_eq!(pixel, color, "image quadrant {i}");
            }
            let mut outside = 1;
            assert_eq!(GdipBitmapGetPixel(dst, 1, 1, &mut outside), STATUS_OK);
            assert_eq!(outside, 0);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
            assert_eq!(GdipDisposeImage(meta), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn native_text_records_recreate_format_and_realized_driver_positions() {
        unsafe {
            let (token, dc) = start();
            let mut file = null_mut();
            let frame = GpRectF {
                x: 0.,
                y: 0.,
                width: 128.,
                height: 96.,
            };
            assert_eq!(
                GdipRecordMetafile(dc, 4, &frame, 2, null(), &mut file),
                STATUS_OK
            );
            DeleteDC(dc);
            let (mut family, mut font, mut brush, mut format, mut g) =
                (null_mut(), null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(GdipGetGenericFontFamilySansSerif(&mut family), STATUS_OK);
            assert_eq!(
                fonts::gdip_create_font(family, 22., 0, 2, &mut font),
                STATUS_OK
            );
            assert_eq!(GdipDeleteFontFamily(family), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff45_67ab, &mut brush), STATUS_OK);
            assert_eq!(GdipCreateStringFormat(0, 0, &mut format), STATUS_OK);
            assert_eq!(GdipSetStringFormatHotkeyPrefix(format, 1), STATUS_OK);
            assert_eq!(
                text::gdip_set_string_format_tab_stops(format, 0., 1, &28.),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            assert_eq!(GdipSetTextRenderingHint(g, 4), STATUS_OK);
            assert_eq!(GdipSetCompositingMode(g, 1), STATUS_OK);
            assert_eq!(gdip_translate_world_transform_impl(g, 6., 3., 0), STATUS_OK);
            let units: Vec<u16> = "A\t&B".encode_utf16().collect();
            assert_eq!(
                GdipDrawString(g, units.as_ptr(), 4, font, &frame, format, brush),
                STATUS_OK
            );
            let glyphs: Vec<u16> = "Raw".encode_utf16().collect();
            let anchor = GpPointF { x: 14., y: 68. };
            assert_eq!(
                GdipDrawDriverString(
                    g,
                    glyphs.as_ptr(),
                    3,
                    font,
                    brush,
                    &anchor,
                    0x15,
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(GdipDeleteStringFormat(format), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteFont(font), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);

            let mut seen = [0; 5];
            assert_eq!(
                metafile::get(file).unwrap().visit(|kind, flags, data| {
                    let dword = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
                    match (kind, flags >> 8) {
                        (0x4008, 6) => {
                            seen[0] += 1;
                            assert_eq!(dword(4), 22f32.to_bits());
                        }
                        (0x4008, 7) => {
                            seen[1] += 1;
                            assert_eq!(dword(32), 1);
                            assert_eq!(dword(52), 1);
                            assert_eq!(dword(60), 28f32.to_bits());
                        }
                        (0x4008, 5) => panic!("text was rasterized during recording"),
                        (0x401c, _) => {
                            seen[2] += 1;
                            assert_eq!(dword(8), 4);
                        }
                        (0x4036, _) => {
                            seen[3] += 1;
                            assert_eq!(dword(4), 1);
                            assert_eq!(dword(12), 3);
                            assert_eq!(f32::from_bits(dword(22)), anchor.x);
                            assert_eq!(f32::from_bits(dword(26)), anchor.y);
                            assert!(f32::from_bits(dword(30)) > anchor.x);
                            assert!(f32::from_bits(dword(38)) > f32::from_bits(dword(30)));
                        }
                        (0x402a, _) => {
                            seen[4] += 1;
                            assert_eq!(f32::from_bits(dword(16)), 6.);
                        }
                        _ => {}
                    }
                    true
                }),
                STATUS_OK
            );
            assert_eq!(seen, [2, 1, 1, 1, 2]);

            let mut target = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    128,
                    96,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut target
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(target, &mut g), STATUS_OK);
            let destination = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 128., y: 0. },
                GpPointF { x: 0., y: 96. },
            ];
            assert_eq!(
                enumerate::draw(g, file, destination, frame, UNIT_PIXEL, null()),
                STATUS_OK
            );
            {
                let entry = get_image(target).unwrap();
                let image = entry.lock().unwrap();
                let visible = |top: u32, bottom: u32| {
                    (top..bottom).any(|y| {
                        (0..128).any(|x| read_pixel_argb(&image, x, y).unwrap() >> 24 != 0)
                    })
                };
                assert!(visible(0, 38));
                assert!(visible(45, 84));
            }
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(target), STATUS_OK);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn composed_gradient_reverses_and_clamps_crossed_stops() {
        let [a, b, c] = [0xff00_0020, 0xff00_00a0, 0xff00_00d0];
        let colors = [(0., a), (0.5, b), (1., c)];
        let factors = [(0., 0.), (0.5, 1.), (1., 0.)];
        assert_eq!(
            compose_ramp(&factors, &colors, true).unwrap(),
            [(0., a), (0.25, b), (0.5, c), (0.75, b), (1., a)]
        );
        let factors = [(0., -1.), (1., 3.)];
        assert_eq!(
            compose_ramp(&factors, &colors, false).unwrap(),
            [(0., a), (0.25, a), (0.375, b), (0.5, c), (1., c)]
        );
        let factors = [(0., 0.), (0.5, 0.), (0.5, 1.), (1., 1.)];
        assert_eq!(
            compose_ramp(&factors, &colors, false).unwrap(),
            [(0., a), (0.5, a), (0.5, c), (1., c)]
        );
        // Highly oscillating factors must not cause an unbounded table.
        let factors: Vec<_> = (0..=2048)
            .map(|i| (i as f32 / 2048., (i & 1) as f32))
            .collect();
        let colors: Vec<_> = (0..=512).map(|i| (i as f32 / 512., a + i)).collect();
        assert_eq!(
            compose_ramp(&factors, &colors, false),
            Err(STATUS_OUT_OF_MEMORY)
        );
    }

    #[test]
    fn recorded_path_and_composed_line_gradients_match_direct_brush_samples() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRectF {
                x: 0.,
                y: 0.,
                width: 128.,
                height: 48.,
            };
            let (mut meta, mut g, mut path_brush, mut line_brush) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafile(dc, 4, &frame, UNIT_PIXEL, null(), &mut meta),
                STATUS_OK
            );
            DeleteDC(dc);
            let path = [
                GpPoint { x: 0, y: 0 },
                GpPoint { x: 64, y: 0 },
                GpPoint { x: 64, y: 48 },
                GpPoint { x: 0, y: 48 },
            ];
            assert_eq!(
                GdipCreatePathGradientI(path.as_ptr(), 4, 4, &mut path_brush),
                STATUS_OK
            );
            assert_eq!(
                GdipSetPathGradientCenterColor(path_brush, 0xff10_2030),
                STATUS_OK
            );
            let mut count = 1;
            assert_eq!(
                GdipSetPathGradientSurroundColorsWithCount(path_brush, &0xff98_7654, &mut count),
                STATUS_OK
            );
            assert_eq!(GdipSetPathGradientGammaCorrection(path_brush, 1), STATUS_OK);
            assert_eq!(
                gradient::gdip_set_path_gradient_focus_scales(path_brush, 0.25, 0.5),
                STATUS_OK
            );
            let line_rect = GpRectF {
                x: 64.,
                width: 64.,
                ..frame
            };
            assert_eq!(
                GdipCreateLineBrushFromRect(&line_rect, 0, 0, 0, 0, &mut line_brush),
                STATUS_OK
            );
            let positions = [0., 0.5, 1.];
            let factors = [0., 1., 0.];
            let colors = [0xffff_0000, 0xff00_ff00, 0xff00_00ff];
            assert_eq!(
                GdipSetLineBlend(line_brush, factors.as_ptr(), positions.as_ptr(), 3),
                STATUS_OK
            );
            assert_eq!(
                GdipSetLinePresetBlend(line_brush, colors.as_ptr(), positions.as_ptr(), 3),
                STATUS_OK
            );
            let bitmap = || {
                let mut image = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        128,
                        48,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        null_mut(),
                        &mut image
                    ),
                    STATUS_OK
                );
                image
            };
            let (direct, replay) = (bitmap(), bitmap());
            for dest in [direct, meta] {
                assert_eq!(GdipGetImageGraphicsContext(dest, &mut g), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, path_brush, 0, 0, 64, 48), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, line_brush, 64, 0, 64, 48), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            }
            assert_eq!(GdipDeleteBrush(line_brush), STATUS_OK);
            assert_eq!(GdipDeleteBrush(path_brush), STATUS_OK);
            let dst = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 128., y: 0. },
                GpPointF { x: 0., y: 48. },
            ];
            assert_eq!(GdipGetImageGraphicsContext(replay, &mut g), STATUS_OK);
            assert_eq!(
                enumerate::draw(g, meta, dst, frame, UNIT_PIXEL, null()),
                STATUS_OK
            );
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            for (x, y) in [
                (2, 3),
                (31, 24),
                (59, 38),
                (66, 4),
                (87, 15),
                (105, 22),
                (126, 43),
            ] {
                let (mut expected, mut actual) = (0, 0);
                assert_eq!(GdipBitmapGetPixel(direct, x, y, &mut expected), STATUS_OK);
                assert_eq!(GdipBitmapGetPixel(replay, x, y, &mut actual), STATUS_OK);
                assert_ne!(expected, 0);
                assert_eq!(actual, expected, "sample {x}, {y}");
            }
            for image in [meta, direct, replay] {
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn recorded_texture_keeps_custom_clamp_color_and_transformed_edge_samples() {
        unsafe {
            let (token, dc) = start();
            let mut meta = null_mut();
            let frame = GpRectF {
                x: 0.,
                y: 0.,
                width: 9.,
                height: 6.,
            };
            assert_eq!(
                GdipRecordMetafile(dc, 4, &frame, UNIT_PIXEL, null(), &mut meta),
                STATUS_OK
            );
            DeleteDC(dc);
            let bitmap = |w, h| {
                let mut image = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        w,
                        h,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        null_mut(),
                        &mut image
                    ),
                    STATUS_OK
                );
                image
            };
            let (source, direct, replay) = (bitmap(2, 1), bitmap(9, 6), bitmap(9, 6));
            let (mut brush, mut attr, mut matrix, mut g) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            let outside = 0xa060_3020;
            assert_eq!(GdipBitmapSetPixel(source, 0, 0, 0xff10_2030), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(source, 1, 0, 0xffc0_3020), STATUS_OK);
            assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
            assert_eq!(
                GdipSetImageAttributesWrapMode(attr, 4, outside, 0),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateTextureIAI(source, attr, 0, 0, 2, 1, &mut brush),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(GdipDisposeImage(source), STATUS_OK);
            assert_eq!(
                gdip_create_matrix2_impl(0., 1., -1., 0., 4.5, 2., &mut matrix),
                STATUS_OK
            );
            assert_eq!(GdipSetTextureTransform(brush, matrix), STATUS_OK);
            assert_eq!(GdipDeleteMatrix(matrix), STATUS_OK);
            let big = (MAX_IMAGE_DIM + 1) as i32;
            for dest in [direct, meta] {
                assert_eq!(GdipGetImageGraphicsContext(dest, &mut g), STATUS_OK);
                if dest == meta {
                    assert_eq!(
                        GdipFillRectangleI(g, brush, 0, 0, big, 6),
                        STATUS_OUT_OF_MEMORY
                    );
                }
                assert_eq!(GdipSetClipRectI(g, 0, 0, 8, 6, 0), STATUS_OK);
                assert_eq!(GdipSetInterpolationMode(g, 3), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, brush, 0, 0, big, 6), STATUS_OK);
                assert_eq!(GdipResetClip(g), STATUS_OK);
                // A wholly exterior footprint needs no image object.
                assert_eq!(GdipFillRectangleI(g, brush, 8, 0, 1, 6), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            }
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            let dst = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 9., y: 0. },
                GpPointF { x: 0., y: 6. },
            ];
            assert_eq!(GdipGetImageGraphicsContext(replay, &mut g), STATUS_OK);
            assert_eq!(
                enumerate::draw(g, meta, dst, frame, UNIT_PIXEL, null()),
                STATUS_OK
            );
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            for y in 0..6 {
                for x in 0..9 {
                    let (mut expected, mut actual) = (0, 0);
                    assert_eq!(GdipBitmapGetPixel(direct, x, y, &mut expected), STATUS_OK);
                    assert_eq!(GdipBitmapGetPixel(replay, x, y, &mut actual), STATUS_OK);
                    if (4..=5).contains(&x) && (2..=3).contains(&y) {
                        assert_ne!(expected, outside);
                    } else {
                        assert_eq!(expected, outside);
                    }
                    assert_eq!(actual, expected, "texel {x},{y}");
                }
            }
            for image in [meta, direct, replay] {
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn plain_and_dual_play_the_clipped_rendition_once_and_keep_comments() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 4,
                y: 6,
                width: 32,
                height: 24,
            };
            let (mut file, mut g, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipCreateSolidFill(0x80ff_0000, &mut brush), STATUS_OK);
            let description: Vec<u16> = "GDI fallback\0".encode_utf16().collect();
            for kind in [3, 5] {
                assert_eq!(
                    GdipRecordMetafileI(
                        dc,
                        kind,
                        &frame,
                        UNIT_PIXEL,
                        description.as_ptr(),
                        &mut file
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
                if kind == 3 {
                    assert_eq!(
                        GdipComment(g, 4, b"EMF+".as_ptr()),
                        STATUS_INVALID_PARAMETER
                    );
                }
                assert_eq!(GdipComment(g, 3, b"tag".as_ptr()), STATUS_OK);
                assert_eq!(GdipSetClipRectI(g, 8, 11, 9, 8, 0), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, brush, 6, 8, 18, 12), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                let image = metafile::get(file).unwrap();
                assert_eq!(image.kind, kind);
                let mut seen = [0; 3];
                assert_eq!(
                    image.visit(|ty, flags, data| {
                        let dword = |i| metafile::dword(data, i).unwrap();
                        match ty {
                            0x4001 => {
                                assert_eq!(flags, 1);
                                seen[0] += 1;
                            }
                            0x4003 => {
                                assert_eq!(data, b"tag");
                                seen[1] += 1;
                            }
                            70 => {
                                assert_eq!(dword(0), 3);
                                assert_eq!(&data[4..7], b"tag");
                                seen[1] += 1;
                            }
                            114 => {
                                seen[2] += 1;
                                assert_eq!(
                                    [dword(0), dword(4), dword(8), dword(12)],
                                    [4, 6, 35, 29]
                                );
                                assert_eq!(dword(32), 0x01ff_0000);
                                assert_eq!([dword(76), dword(80), dword(84)], [108, 40, 148]);
                                assert_eq!(dword(100), 40);
                                assert_eq!(dword(112), 0x0020_0001);
                                let w = dword(104) as usize;
                                let h = (dword(108) as i32).unsigned_abs() as usize;
                                assert_eq!(data.len(), 140 + 4 * w * h);
                                assert_eq!(dword(140), 0);
                                assert_eq!(dword(140 + 4 * ((h / 3) * w + w / 4)), 0x8080_0000);
                            }
                            _ => {}
                        }
                        true
                    }),
                    STATUS_OK
                );
                assert_eq!(seen, [(kind == 5) as i32, 1, 1]);
                let mut out = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        32,
                        24,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        null_mut(),
                        &mut out
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipGetImageGraphicsContext(out, &mut g), STATUS_OK);
                let points = [
                    GpPointF { x: 0., y: 0. },
                    GpPointF { x: 32., y: 0. },
                    GpPointF { x: 0., y: 24. },
                ];
                assert_eq!(
                    enumerate::draw(g, file, points, frame.into(), UNIT_PIXEL, null()),
                    STATUS_OK
                );
                for (x, y, expected) in [(0, 0, 0), (8, 8, 0x80ff_0000), (19, 16, 0)] {
                    let mut pixel = 0;
                    assert_eq!(GdipBitmapGetPixel(out, x, y, &mut pixel), STATUS_OK);
                    assert_eq!(pixel, expected, "kind {kind}, {x}, {y}");
                }
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                assert_eq!(GdipDisposeImage(out), STATUS_OK);
                assert_eq!(GdipDisposeImage(file), STATUS_OK);
            }
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn downlevel_bitmap_limit_changes_dib_size_and_rejects_oversized_output() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 96,
                height: 64,
            };
            let (mut file, mut g) = (null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafileI(dc, 3, &frame, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(file, 24),
                STATUS_OK
            );
            assert_eq!(GdipGraphicsClear(g, 0xff12_3456), STATUS_OK);
            let mut overlay = null_mut();
            assert_eq!(GdipCreateSolidFill(0x8010_f020, &mut overlay), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, overlay, 40, 20, 12, 12), STATUS_OK);
            assert_eq!(GdipDeleteBrush(overlay), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            let image = metafile::get(file).unwrap();
            let mut count = 0;
            assert_eq!(
                image.visit(|kind, _, data| {
                    if kind == 81 {
                        count += 1;
                        let dword = |i| metafile::dword(data, i).unwrap();
                        let dims = |extent: u32, dpi: f32| {
                            ((extent as f64 * (24. / dpi as f64).min(1.)).round() as u32).max(1)
                        };
                        assert_eq!(
                            [dword(32), dword(36)],
                            [dims(96, image.xres), dims(64, image.yres)]
                        );
                        assert_eq!([dword(64), dword(68)], [96, 64]);
                        assert_eq!(dword(112), 0xff12_3456);
                    }
                    true
                }),
                STATUS_OK
            );
            assert_eq!(count, 1);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);

            let oversized = GpRect {
                width: 20_000,
                height: 20_000,
                ..frame
            };
            assert_eq!(
                GdipRecordMetafileI(dc, 5, &oversized, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(file, u32::MAX),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g, 0x80ab_cdef), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OUT_OF_MEMORY);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn opaque_integer_geometry_stays_editable_in_the_gdi_rendition() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 64,
                height: 48,
            };
            let (mut file, mut g, mut brush, mut path) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(GdipCreateSolidFill(0xff12_3456, &mut brush), STATUS_OK);
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 27, 4, 32, 26), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 34, 10, 12, 12), STATUS_OK);
            for kind in [3, 5] {
                assert_eq!(
                    GdipRecordMetafileI(dc, kind, &frame, UNIT_PIXEL, null(), &mut file),
                    STATUS_OK
                );
                assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
                assert_eq!(GdipGraphicsClear(g, 0xffed_cbab), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, brush, 3, 5, 9, 14), STATUS_OK);
                assert_eq!(GdipFillPath(g, brush, path), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                let image = metafile::get(file).unwrap();
                assert_eq!(metafile::dword(&image.enhanced().unwrap(), 56), Ok(2));
                let mut counts = [0; 4];
                assert_eq!(
                    image.visit(|ty, _, data| {
                        let dword = |i| metafile::dword(data, i).unwrap();
                        match ty {
                            39 => {
                                if counts[0] != 0 {
                                    assert_eq!(dword(8), 0x0056_3412);
                                }
                                counts[0] += 1;
                            }
                            40 => counts[1] += 1,
                            43 => {
                                if counts[2] != 0 {
                                    assert_eq!(
                                        [dword(0), dword(4), dword(8), dword(12)],
                                        [3, 5, 11, 18]
                                    );
                                }
                                counts[2] += 1;
                            }
                            91 => {
                                assert_eq!(
                                    [dword(16), dword(20), dword(24), dword(28)],
                                    [2, 8, 4, 4]
                                );
                                counts[3] += 1;
                            }
                            81 | 114 => panic!("unexpected raster fallback"),
                            _ => {}
                        }
                        true
                    }),
                    STATUS_OK
                );
                assert_eq!(counts, [3, 3, 2, 1]);

                let mut out = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        64,
                        48,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        null_mut(),
                        &mut out
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipGetImageGraphicsContext(out, &mut g), STATUS_OK);
                let points = [
                    GpPointF { x: 0., y: 0. },
                    GpPointF { x: 64., y: 0. },
                    GpPointF { x: 0., y: 48. },
                ];
                assert_eq!(
                    enumerate::draw(g, file, points, frame.into(), UNIT_PIXEL, null()),
                    STATUS_OK
                );
                for (x, y, color) in [
                    (4, 7, 0xff12_3456),
                    (11, 18, 0xff12_3456),
                    (12, 19, 0xffed_cbab),
                    (30, 8, 0xff12_3456),
                    (38, 16, 0xffed_cbab),
                ] {
                    let mut pixel = 0;
                    assert_eq!(GdipBitmapGetPixel(out, x, y, &mut pixel), STATUS_OK);
                    assert_eq!(pixel, color, "kind {kind}, {x}, {y}");
                }
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
                assert_eq!(GdipDisposeImage(out), STATUS_OK);
                assert_eq!(GdipDisposeImage(file), STATUS_OK);
            }
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            DeleteDC(dc);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn plain_emf_preserves_clipped_fractional_and_wide_polygons_as_vectors() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 16,
                height: 12,
            };
            let (mut file, mut g, mut brush, mut path) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafileI(dc, 3, &frame, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            DeleteDC(dc);
            let bitmap = || {
                let mut out = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(
                        16,
                        12,
                        0,
                        PIXEL_FORMAT_32BPP_ARGB,
                        null_mut(),
                        &mut out
                    ),
                    STATUS_OK
                );
                out
            };
            let (direct, replay) = (bitmap(), bitmap());
            assert_eq!(GdipCreateSolidFill(0xff10_8090, &mut brush), STATUS_OK);
            let triangle = [
                GpPointF { x: -2.25, y: 0.5 },
                GpPointF {
                    x: 50_000.5,
                    y: 0.5,
                },
                GpPointF { x: -2.25, y: 14.5 },
            ];
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 9, 6, 50_000, 4), STATUS_OK);
            assert_eq!(GdipAddPathRectangleI(path, 11, 7, 3, 2), STATUS_OK);
            for image in [direct, file] {
                assert_eq!(GdipGetImageGraphicsContext(image, &mut g), STATUS_OK);
                assert_eq!(GdipSetClipRectI(g, 3, 2, 5, 6, 0), STATUS_OK);
                assert_eq!(
                    GdipFillPolygon(g, brush, triangle.as_ptr(), 3, 0),
                    STATUS_OK
                );
                assert_eq!(GdipResetClip(g), STATUS_OK);
                assert_eq!(GdipFillRectangleI(g, brush, 10, 1, 2, 2), STATUS_OK);
                assert_eq!(GdipFillPath(g, brush, path), STATUS_OK);
                assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            }
            assert_eq!(GdipDeletePath(path), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            let mut seen = Vec::new();
            assert_eq!(
                metafile::get(file).unwrap().visit(|kind, _, data| {
                    match kind {
                        30 => seen.push(kind),
                        35 => {
                            assert_eq!(metafile::dword(data, 0), Ok(0.25f32.to_bits()));
                            seen.push(kind);
                        }
                        3 => {
                            assert_eq!(metafile::dword(data, 20), Ok((-9i32) as u32));
                            assert_eq!(metafile::dword(data, 28), Ok(200_002));
                            seen.push(kind);
                        }
                        8 => {
                            assert_eq!(metafile::dword(data, 16), Ok(2));
                            seen.push(kind);
                        }
                        81 | 114 => panic!("lossless polygon unexpectedly rasterized"),
                        _ => {}
                    }
                    true
                }),
                STATUS_OK
            );
            assert_eq!(seen, [30, 35, 3, 30, 8]);
            assert_eq!(GdipGetImageGraphicsContext(replay, &mut g), STATUS_OK);
            let dst = [
                GpPointF { x: 0., y: 0. },
                GpPointF { x: 16., y: 0. },
                GpPointF { x: 0., y: 12. },
            ];
            assert_eq!(
                enumerate::draw(g, file, dst, frame.into(), UNIT_PIXEL, null()),
                STATUS_OK
            );
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            for y in 0..12 {
                for x in 0..16 {
                    let (mut actual, mut expected) = (0, 0);
                    assert_eq!(GdipBitmapGetPixel(direct, x, y, &mut expected), STATUS_OK);
                    assert_eq!(GdipBitmapGetPixel(replay, x, y, &mut actual), STATUS_OK);
                    assert_eq!(actual, expected, "pixel {x},{y}");
                }
            }
            for image in [file, direct, replay] {
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn plain_emf_overflow_discards_the_whole_vector_pass_before_rasterizing() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 16,
                height: 12,
            };
            let (mut file, mut g, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafileI(dc, 3, &frame, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            DeleteDC(dc);
            assert_eq!(
                GdipSetMetafileDownLevelRasterizationLimit(file, 1200),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            let color = 0xff10_8090;
            assert_eq!(GdipCreateSolidFill(color, &mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 1, 1, 2, 2), STATUS_OK);
            // Scaling the left edge to an integer would make the right
            // edge too large for a signed GDI POINT.
            let tiny = 2.0_f32.powi(-25);
            let triangle = [
                GpPointF { x: tiny, y: 4. },
                GpPointF {
                    x: 50_000.25,
                    y: 4.,
                },
                GpPointF { x: tiny, y: 8. },
            ];
            assert_eq!(
                GdipFillPolygon(g, brush, triangle.as_ptr(), 3, 0),
                STATUS_OK
            );
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            let mut records = Vec::new();
            assert_eq!(
                metafile::get(file).unwrap().visit(|kind, _, data| {
                    records.push(kind);
                    if kind == 114 {
                        // offBitsSrc includes the EMR header, omitted by visit.
                        let bits = metafile::dword(data, 92 - 8).unwrap() as usize - 8;
                        let pixel =
                            |x: usize, y: usize| metafile::dword(data, bits + 4 * (x + 16 * y));
                        assert_eq!(pixel(1, 1), Ok(color));
                        assert_eq!(pixel(14, 5), Ok(color));
                        assert_eq!(pixel(14, 10), Ok(0));
                    }
                    true
                }),
                STATUS_OK
            );
            assert_eq!(records, [1, 114, 14]);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn downlevel_strips_share_a_projection_and_do_not_repeat_crossing_shapes() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 8,
                height: 6,
            };
            let (mut file, mut g, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafileI(dc, 4, &frame, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            DeleteDC(dc);
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g, 0x80ff_0000), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff00_ff00, &mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 2, 2, 3, 3), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);

            let image = metafile::get(file).unwrap();
            let mut body = GdiBody::default();
            // The same code splits a 4096 x 4096 image at the real 64 MiB
            // cap. Here a three-row limit exercises both halves economically.
            body.rasterize::<244>(file, &image, u32::MAX).unwrap();
            assert_eq!(body.bounds, Some([0, 0, 7, 5]));
            assert_eq!(body.count, 2);
            let mut rest = &body.bytes[..];
            for start in [0, 3] {
                let (ty, record, next) = metafile::next_record(rest).unwrap();
                rest = next;
                assert_eq!(ty, 114);
                assert_eq!(record.len(), 244);
                let read = |i| metafile::dword(record, i).unwrap();
                assert_eq!(
                    [read(8), read(12), read(16), read(20)],
                    [0, start, 7, start + 2]
                );
                assert_eq!([read(24), read(28), read(32), read(36)], [0, start, 8, 3]);
                for row in 0..3 {
                    for x in 0..8 {
                        let expected = if (2..5).contains(&x) && (2..5).contains(&(start + row)) {
                            0xff00_ff00
                        } else {
                            0x8080_0000
                        };
                        assert_eq!(read(148 + 4 * (row as usize * 8 + x)), expected);
                    }
                }
            }
            assert!(rest.is_empty());
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn saved_clip_quality_and_text_contrast_survive_dual_recording_and_restore() {
        unsafe {
            let (token, dc) = start();
            let frame = GpRect {
                x: 0,
                y: 0,
                width: 50,
                height: 28,
            };
            let (mut file, mut g, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipRecordMetafileI(dc, 5, &frame, UNIT_PIXEL, null(), &mut file),
                STATUS_OK
            );
            DeleteDC(dc);
            assert_eq!(GdipGetImageGraphicsContext(file, &mut g), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff12_3456, &mut brush), STATUS_OK);
            let mut save = 0;
            assert_eq!(GdipSaveGraphics(g, &mut save), STATUS_OK);
            assert_eq!(GdipSetClipRectI(g, 7, 5, 9, 6, 0), STATUS_OK);
            assert_eq!(GdipSetTextContrast(g, 0x1000), STATUS_OK);
            assert_eq!(GdipSetCompositingQuality(g, 3), STATUS_OK);
            // An unrepresentable 12-bit field rolls back the entire operation,
            // including the already serialized clip and brush state.
            assert_eq!(
                GdipFillRectangleI(g, brush, 0, 0, 50, 28),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipSetTextContrast(g, 8), STATUS_OK);
            assert_eq!(GdipSetCompositingQuality(g, 256), STATUS_OK);
            assert_eq!(
                GdipFillRectangleI(g, brush, 0, 0, 50, 28),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipSetCompositingQuality(g, 3), STATUS_OK);
            assert_eq!(GdipSetPixelOffsetMode(g, -2), STATUS_OK);
            assert_eq!(
                GdipFillRectangleI(g, brush, 0, 0, 50, 28),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipSetPixelOffsetMode(g, 0), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 0, 0, 50_000, 28), STATUS_OK);
            assert_eq!(GdipRestoreGraphics(g, save), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 20, 12, 6, 4), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            let mut settings = Vec::new();
            let mut rects = Vec::new();
            assert_eq!(
                metafile::get(file).unwrap().visit(|ty, flags, data| {
                    match ty {
                        0x4020 | 0x4024 | 0x4031 | 0x4032 => settings.push((ty, flags)),
                        43 => rects.push(
                            [0, 4, 8, 12].map(|offset| metafile::dword(data, offset).unwrap()),
                        ),
                        _ => {}
                    }
                    true
                }),
                STATUS_OK
            );
            assert_eq!(
                settings,
                [
                    (0x4032, 0),
                    (0x4020, 8),
                    (0x4024, 3),
                    (0x4031, 0),
                    (0x4020, 4),
                    (0x4024, 0)
                ]
            );
            assert_eq!(rects, [[7, 5, 15, 10], [20, 12, 25, 15]]);
            assert_eq!(GdipDisposeImage(file), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn continued_objects_keep_every_byte_and_one_object_tag_across_boundaries() {
        let device = Device {
            pixels: [1920, 960],
            mm: [508, 254],
            dpi: [96., 96.],
            logical: [96, 96],
            flags: 1,
        };
        for len in [1, 63, 64, 65, 123, 124, 125, 193, 2049] {
            let mut writer = Recorder::new(device, 4, None, &[]).unwrap();
            let bytes: Vec<_> = (0..len).map(|i| (i * 37 + 8) as u8).collect();
            writer
                .object_data::<64>(0x052a, len, |out| out.copy_from_slice(&bytes))
                .unwrap();
            let file = writer.complete().unwrap();
            assert!(metafile::enhanced_bounds(&file).is_ok());
            let mut rest = &file[..];
            let mut reconstructed = Vec::new();
            let mut final_parts = 0;
            while !rest.is_empty() {
                let (kind, record, next) = metafile::next_record(rest).unwrap();
                rest = next;
                if kind != 70 {
                    continue;
                }
                let plus = metafile::plus_comment(record).unwrap().unwrap();
                let header = metafile::dword(plus, 0).unwrap();
                if header as u16 != 0x4008 {
                    continue;
                }
                assert_eq!((header >> 16) & 0x7fff, 0x052a);
                let size = metafile::dword(plus, 8).unwrap() as usize;
                assert!((1..=64).contains(&size));
                assert_eq!(final_parts, 0);
                let payload = &plus[12..12 + size];
                if header >> 31 == 1 {
                    assert_eq!(metafile::dword(payload, 0).unwrap(), len as u32);
                    assert_eq!(size, 64);
                    reconstructed.extend_from_slice(&payload[4..]);
                } else {
                    final_parts += 1;
                    reconstructed.extend_from_slice(payload);
                }
                assert!(plus[12 + size..].iter().all(|b| *b == 0));
            }
            assert_eq!(final_parts, 1);
            assert_eq!(reconstructed, bytes);
        }
        let mut writer = Recorder::new(device, 4, None, &[]).unwrap();
        let before = writer.bytes.len();
        assert_eq!(
            writer.object(5, MAX_OWNED_BYTES, |_| panic!("allocation limit bypassed")),
            Err(STATUS_OUT_OF_MEMORY)
        );
        assert_eq!(writer.next_object, 0);
        assert_eq!(writer.bytes.len(), before);
    }

    #[test]
    fn recording_ordinal_handlers_are_typed() {
        let record_i: unsafe extern "win64" fn(
            Handle,
            usize,
            u32,
            *const GpRect,
            u32,
            LPCWSTR,
            *mut Handle,
        ) -> GpStatus = GdipRecordMetafileStreamI;
        for (ordinal, name, expected) in [
            (63, "GdipComment", GdipComment as *const ()),
            (449, "GdipRecordMetafile", GdipRecordMetafile as *const ()),
            (
                450,
                "GdipRecordMetafileFileName",
                GdipRecordMetafileFileName as *const (),
            ),
            (
                451,
                "GdipRecordMetafileFileNameI",
                GdipRecordMetafileFileNameI as *const (),
            ),
            (452, "GdipRecordMetafileI", GdipRecordMetafileI as *const ()),
            (
                453,
                "GdipRecordMetafileStream",
                GdipRecordMetafileStream as *const (),
            ),
            (454, "GdipRecordMetafileStreamI", record_i as *const ()),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(expected), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", ordinal),
                Some(expected),
                "{name}"
            );
        }
    }
}
