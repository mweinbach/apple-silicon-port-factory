// Adapted from Wine 12.0-rc2 dlls/avifil32/{api,getframe}.c and include/vfw.h.
// Copyright 2002-2003 Michael Günnewig, LGPL-2.1-or-later.
//! IGetFrame for indexed, independently decodable video samples. The packed
//! DIB remains owned by the reader until another frame or format is selected.

use super::{
    with_stream, AVIStreamAddRef, AVIStreamRelease, AviStreamData, AVIERR_BADPARAM, AVIERR_OK,
    AVIERR_UNSUPPORTED, FCC_VIDS,
};
use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid};
use crate::misc::msvfw32::{decode_avi_frame, BitmapInfoHeader, BI_RGB, FCC_UYVY, FCC_YUY2};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const IID_GET_FRAME: Guid = guid("00020023-0000-0000-c000-000000000046");
const AVIERR_ERROR: i32 = 0x8004_40c7u32 as i32;

struct Reader {
    stream: usize,
    state: Mutex<State>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { AVIStreamRelease(self.stream) };
    }
}

struct State {
    input: BitmapInfoHeader,
    output: BitmapInfoHeader,
    prefix: Vec<u8>,
    dib: Vec<u8>,
    fixed: bool,
    current: Option<i32>,
}

fn byte_count(bi: &BitmapInfoHeader) -> Option<u32> {
    if bi.bi_width <= 0 || bi.bi_height == 0 || bi.bi_height == i32::MIN {
        return None;
    }
    let stride = (bi.bi_width as u64 * bi.bi_bit_count as u64).div_ceil(32) * 4;
    u32::try_from(stride.checked_mul(bi.bi_height.unsigned_abs() as u64)?).ok()
}

impl State {
    unsafe fn select(stream: &AviStreamData, wanted: *const BitmapInfoHeader) -> Option<Self> {
        // This reader has no delta-frame decoder or per-frame palette changes.
        if stream.fcc_type != FCC_VIDS
            || stream.format.len() < 40
            || stream.dw_flags & 0x0001_0000 != 0
        {
            return None;
        }
        let mut input = stream
            .format
            .as_ptr()
            .cast::<BitmapInfoHeader>()
            .read_unaligned();
        if input.bi_size != 40 || input.bi_planes != 1 {
            return None;
        }
        let depth = match input.bi_compression {
            BI_RGB if matches!(input.bi_bit_count, 8 | 16 | 24 | 32) => input.bi_bit_count,
            FCC_YUY2 | FCC_UYVY if input.bi_bit_count == 16 && input.bi_width & 1 == 0 => 24,
            _ => return None,
        };
        input.bi_size_image = byte_count(&input)?;
        let mut output = BitmapInfoHeader {
            bi_bit_count: depth,
            bi_compression: BI_RGB,
            bi_clr_used: 0,
            bi_clr_important: 0,
            ..input
        };
        if wanted as usize > 1 {
            let request = wanted.read_unaligned();
            if request.bi_size != 40
                || request.bi_compression != BI_RGB
                || request.bi_planes != 1
                || (request.bi_width != 0 && request.bi_width != input.bi_width)
                || (request.bi_height != 0
                    && request.bi_height.unsigned_abs() != input.bi_height.unsigned_abs())
                || !(request.bi_bit_count == depth
                    || (matches!(depth, 24 | 32) && matches!(request.bi_bit_count, 24 | 32)))
            {
                return None;
            }
            output.bi_bit_count = request.bi_bit_count;
            if request.bi_height != 0 {
                output.bi_height = request.bi_height;
            }
        }
        output.bi_size_image = byte_count(&output)?;
        let colors = if output.bi_bit_count == 8 {
            let count = if input.bi_clr_used == 0 {
                256
            } else {
                input.bi_clr_used
            };
            if count > 256 {
                return None;
            }
            output.bi_clr_used = count;
            count as usize
        } else {
            0
        };
        let mut prefix = stream.format.get(..40 + colors * 4)?.to_vec();
        prefix
            .as_mut_ptr()
            .cast::<BitmapInfoHeader>()
            .write_unaligned(output);
        Some(Self {
            input,
            output,
            prefix,
            dib: Vec::new(),
            fixed: false,
            current: None,
        })
    }

    fn decode(&mut self, raw: &[u8], pos: i32) -> Option<*mut c_void> {
        if raw.len() < self.input.bi_size_image as usize {
            return None;
        }
        let header = self.prefix.len();
        let size = header.checked_add(self.output.bi_size_image as usize)?;
        self.dib
            .try_reserve(size.saturating_sub(self.dib.len()))
            .ok()?;
        self.dib.resize(size, 0);
        self.dib[..header].copy_from_slice(&self.prefix);
        if !decode_avi_frame(self.input, raw, self.output, &mut self.dib[header..]) {
            self.current = None;
            return None;
        }
        self.current = Some(pos);
        Some(self.dib.as_mut_ptr().cast())
    }
}

unsafe extern "win64" fn query(
    this: *mut ComObj<Reader>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    qi_helper(this, iid, out, &[IID_GET_FRAME])
}

unsafe extern "win64" fn get(this: *mut ComObj<Reader>, position: i32) -> *mut c_void {
    if position < 0 {
        return null_mut();
    }
    let reader = ComObj::inner(this);
    let mut state = reader.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.fixed && state.current == Some(position) {
        return state.dib.as_mut_ptr().cast();
    }
    with_stream(reader.stream, |file, stream| {
        let pos = (position as u32).checked_sub(stream.dw_start)?;
        if pos >= stream.dw_length {
            return None;
        }
        let unit = stream.dw_sample_size as usize;
        let (slot, skip) = if unit == 0 {
            (pos as usize, 0)
        } else {
            let byte = u64::from(pos) * unit as u64;
            let slot = stream
                .index
                .partition_point(|&(_, base)| base <= byte)
                .checked_sub(1)?;
            (slot, usize::try_from(byte - stream.index[slot].1).ok()?)
        };
        let chunk = file.chunks.get(stream.index.get(slot)?.0)?;
        let data = chunk.data.get(skip..)?;
        let frame = if unit == 0 { data } else { data.get(..unit)? };
        state.decode(frame, position)
    })
    .flatten()
    .unwrap_or(null_mut())
}

unsafe extern "win64" fn begin(
    this: *mut ComObj<Reader>,
    start: i32,
    _end: i32,
    _rate: i32,
) -> i32 {
    if get(this, start).is_null() {
        return AVIERR_ERROR;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fixed = true;
    AVIERR_OK
}

unsafe extern "win64" fn end(this: *mut ComObj<Reader>) -> i32 {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fixed = false;
    AVIERR_OK
}

unsafe extern "win64" fn set_format(
    this: *mut ComObj<Reader>,
    wanted: *const BitmapInfoHeader,
    bits: *mut c_void,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
) -> i32 {
    if !bits.is_null() || x != 0 || y != 0 || dx != -1 || dy != -1 {
        return AVIERR_UNSUPPORTED;
    }
    let reader = ComObj::inner(this);
    let Some(new) = with_stream(reader.stream, |_, stream| State::select(stream, wanted)) else {
        return AVIERR_BADPARAM;
    };
    let Some(new) = new else {
        return AVIERR_UNSUPPORTED;
    };
    *reader.state.lock().unwrap_or_else(|e| e.into_inner()) = new;
    AVIERR_OK
}

pub(super) unsafe fn open(stream: usize, wanted: *const BitmapInfoHeader) -> *mut c_void {
    let Some(state) = with_stream(stream, |_, source| State::select(source, wanted)).flatten()
    else {
        return null_mut();
    };
    if AVIStreamAddRef(stream) == 0 {
        return null_mut();
    }
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Reader> as *const () as usize,
            com_release::<Reader> as *const () as usize,
            get as *const () as usize,
            begin as *const () as usize,
            end as *const () as usize,
            set_format as *const () as usize,
        ]
    });
    ComObj::new(
        table,
        Reader {
            stream,
            state: Mutex::new(state),
        },
    )
    .cast()
}
