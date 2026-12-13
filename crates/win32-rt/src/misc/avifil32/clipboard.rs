//! The VfW clipboard functions transfer copies. Keep a complete RIFF/AVI in
//! CF_RIFF, plus the standard first-frame DIB, palette and audio formats
//! described by the Windows SDK for AVIPutFileOnClipboard. No file path or
//! guest interface pointer is stored on the clipboard.

use super::*;
use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};
use crate::misc::gdi32::{CreatePalette, DeleteObject};
use crate::user32::misc::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};

const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_RIFF: u32 = 11;
const CF_WAVE: u32 = 12;
const CLIPBRD_E_CANT_OPEN: HRESULT = 0x800401d0u32 as i32;
const CLIPBRD_E_CANT_EMPTY: HRESULT = 0x800401d1u32 as i32;
const CLIPBRD_E_CANT_SET: HRESULT = 0x800401d2u32 as i32;

struct Clipboard;
impl Clipboard {
    unsafe fn open() -> Result<Self, HRESULT> {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(CLIPBRD_E_CANT_OPEN);
        }
        Ok(Self)
    }

    unsafe fn clear(&self) -> Result<(), HRESULT> {
        if EmptyClipboard() == 0 {
            return Err(CLIPBRD_E_CANT_EMPTY);
        }
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

// Prepare every allocation before replacing the previous clipboard. Once
// accepted by USER32, the handle belongs to USER32 until the next change.
struct Format(u32, usize);

impl Drop for Format {
    fn drop(&mut self) {
        unsafe {
            if self.1 != 0 {
                if self.0 == CF_PALETTE {
                    DeleteObject(self.1);
                } else {
                    GlobalFree(self.1 as HANDLE);
                }
            }
        }
    }
}

impl Format {
    unsafe fn bytes(kind: u32, bytes: &[u8]) -> Result<Self, HRESULT> {
        let mem = GlobalAlloc(0x42, bytes.len());
        if mem.is_null() {
            return Err(AVIERR_MEMORY);
        }
        let data = Self(kind, mem as usize);
        let dst = GlobalLock(mem).cast::<u8>();
        if dst.is_null() {
            return Err(AVIERR_MEMORY);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        GlobalUnlock(mem);
        Ok(data)
    }

    unsafe fn publish(mut self) -> Result<(), HRESULT> {
        if SetClipboardData(self.0, self.1) == 0 {
            return Err(CLIPBRD_E_CANT_SET);
        }
        self.1 = 0;
        Ok(())
    }
}

fn file_copy(file: usize) -> Result<Vec<u8>, HRESULT> {
    let state = file_for(file).ok_or_else(|| {
        if custom_file::get(file).is_some() {
            log::warn!("AVIPutFileOnClipboard: external file handlers cannot be snapshotted");
            AVIERR_UNSUPPORTED
        } else {
            AVIERR_BADHANDLE
        }
    })?;
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.ensure_samples()?;
    if guard.streams.is_empty() {
        return Err(AVIERR_NODATA);
    }
    if let edit::Storage::Collection(handles) = &guard.storage {
        let handles: Vec<_> = handles.iter().map(edit::Retained::handle).collect();
        // The parent Arc retains the stream collection while a handler reenters.
        drop(guard);
        let mut streams = Vec::new();
        let mut chunks = Vec::new();
        for (i, handle) in handles.into_iter().enumerate() {
            let clip = edit::snapshot(handle, false, None)?;
            streams.push(clip.stream);
            for mut chunk in clip.chunks {
                chunk.stream_idx = i;
                chunks.push(chunk);
            }
        }
        return serialize_riff_avi(&streams, &chunks, &metadata::Layout::default(), 0);
    }
    if guard.wave() {
        return serialize_riff_avi(
            &guard.streams,
            &guard.chunks,
            &metadata::Layout::default(),
            0,
        );
    }
    guard.encoded()
}

fn detached(bytes: &[u8]) -> Result<Arc<Mutex<AviFileState>>, HRESULT> {
    let avi = parse_riff_avi(bytes)?;
    Ok(Arc::new(Mutex::new(AviFileState {
        storage: edit::Storage::File(Container::Avi),
        backing: None,
        writable: false,
        dirty: false,
        flags: avi.flags,
        streams: avi.streams,
        chunks: avi.chunks,
        layout: avi.layout,
    })))
}

unsafe fn video_formats(stream: usize, list: &mut Vec<Format>) -> Result<(), HRESULT> {
    let reader = AVIStreamGetFrameOpen(stream, std::ptr::null());
    if reader.is_null() {
        return Err(AVIERR_UNSUPPORTED);
    }
    let result = (|| {
        // This reader was opened on our own decoded, immutable RIFF snapshot.
        let data = AVIStreamGetFrame(reader, AVIStreamStart(stream)).cast::<u8>();
        if data.is_null() {
            return Err(AVIERR_BADFORMAT);
        }
        let hdr = data
            .cast::<crate::misc::msvfw32::BitmapInfoHeader>()
            .read_unaligned();
        let colors = if hdr.bi_bit_count <= 8 {
            frame::indexed_colors(hdr.bi_bit_count, hdr.bi_clr_used).ok_or(AVIERR_BADFORMAT)?
        } else {
            0
        };
        let dib = std::slice::from_raw_parts(data, 40 + 4 * colors + hdr.bi_size_image as usize);
        list.push(Format::bytes(CF_DIB, dib)?);
        if colors != 0 {
            let mut palette = vec![0u8; 4 + colors * 4];
            palette[..2].copy_from_slice(&0x300u16.to_le_bytes());
            palette[2..4].copy_from_slice(&(colors as u16).to_le_bytes());
            for (i, rgb) in dib[40..40 + colors * 4].chunks_exact(4).enumerate() {
                palette[4 + i * 4..8 + i * 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], 0]);
            }
            let handle = CreatePalette(palette.as_ptr());
            if handle == 0 {
                return Err(AVIERR_MEMORY);
            }
            list.push(Format(CF_PALETTE, handle));
        }
        Ok(())
    })();
    AVIStreamGetFrameClose(reader);
    result
}

pub(super) unsafe fn put(file: usize) -> Result<(), HRESULT> {
    let bytes = file_copy(file)?;
    let snapshot = detached(&bytes)?;
    let mut list = vec![Format::bytes(CF_RIFF, &bytes)?];
    for kind in [FCC_VIDS, FCC_AUDS] {
        let index = snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .streams
            .iter()
            .position(|s| s.fcc_type == kind);
        let Some(index) = index else { continue };
        let stream = insert_stream(Arc::clone(&snapshot), index);
        let result = if AVIStreamLength(stream) == 0 {
            Ok(())
        } else if kind == FCC_VIDS {
            video_formats(stream, &mut list)
        } else {
            edit::snapshot(stream, false, None)
                .and_then(|clip| wave::serialize(&[clip.stream], &clip.chunks, &[]))
                .and_then(|wave| Format::bytes(CF_WAVE, &wave))
                .map(|format| list.push(format))
        };
        AVIStreamRelease(stream);
        if let Err(hr) = result {
            // The full file is still representable when a codec is unavailable.
            if hr != AVIERR_UNSUPPORTED && hr != AVIERR_BADFORMAT {
                return Err(hr);
            }
            log::warn!("AVIPutFileOnClipboard: preview unavailable for stream {index}, hr={hr:#x}");
        }
    }
    let clipboard = Clipboard::open()?;
    clipboard.clear()?;
    for format in list {
        format.publish()?;
    }
    Ok(())
}

// GlobalSize includes allocator padding. Parse just the declared RIFF envelope.
unsafe fn riff(copy: bool) -> Result<Option<Vec<u8>>, HRESULT> {
    let mem = GetClipboardData(CF_RIFF) as HANDLE;
    if mem.is_null() || GlobalSize(mem) < 12 {
        return Ok(None);
    }
    let ptr = GlobalLock(mem).cast::<u8>();
    if ptr.is_null() {
        return Err(AVIERR_BADHANDLE);
    }
    let header = std::slice::from_raw_parts(ptr, 12);
    let result = if &header[..4] != b"RIFF" || &header[8..] != b"AVI " {
        Ok(None)
    } else if !copy {
        Ok(Some(Vec::new()))
    } else {
        let size = 8 + read_le_u32(header, 4).unwrap() as usize;
        if size < 12 || size > GlobalSize(mem) {
            Err(AVIERR_BADFORMAT)
        } else {
            copy_avi_input(ptr, size).map(Some)
        }
    };
    GlobalUnlock(mem);
    result
}

pub(super) unsafe fn clear() -> Result<(), HRESULT> {
    let clipboard = Clipboard::open()?;
    if riff(false)?.is_none() {
        return Err(AVIERR_NODATA);
    }
    clipboard.clear()
}

pub(super) unsafe fn get() -> Result<usize, HRESULT> {
    let _clipboard = Clipboard::open()?;
    if let Some(bytes) = riff(true)? {
        return detached(&bytes).map(insert_file);
    }
    let mut handles = Vec::new();
    let result = (|| {
        for format in [CF_DIB, CF_WAVE] {
            let mem = GetClipboardData(format) as HANDLE;
            if mem.is_null() {
                continue;
            }
            let mut stream = 0;
            let hr = edit::from_global(format, mem, &mut stream);
            if hr < 0 {
                return Err(hr);
            }
            handles.push(stream);
        }
        if handles.is_empty() {
            return Err(AVIERR_NODATA);
        }
        edit::collection(handles.as_ptr(), handles.len()).map(insert_file)
    })();
    for h in handles {
        AVIStreamRelease(h);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn wave() -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
        push_chunk(
            &mut bytes,
            *b"fmt ",
            &[1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x40, 0x1f, 0, 0, 1, 0, 8, 0],
        );
        push_chunk(&mut bytes, *b"data", b"1234");
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    #[test]
    fn wave_avi_and_preview_are_owned_copies_and_clear_is_selective() {
        assert!(!crate::macos::clipboard_sync_enabled());
        unsafe {
            let clip = Clipboard::open().unwrap();
            clip.clear().unwrap();
            let audio = wave();
            Format::bytes(CF_WAVE, &audio).unwrap().publish().unwrap();
            drop(clip);
            assert_eq!(AVIClearClipboard(), AVIERR_NODATA);
            assert_eq!(AVIPutFileOnClipboard(0), AVIERR_BADHANDLE);
            let mut raw = [0x55u8; 10];
            let slot = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(AVIGetFromClipboard(slot), S_OK);
            assert_eq!((raw[0], raw[9]), (0x55, 0x55));
            let file = slot.read_unaligned();
            assert_eq!(AVIPutFileOnClipboard(file), S_OK);
            assert_eq!(AVIFileRelease(file), 0);
            let clip = Clipboard::open().unwrap();
            assert!(riff(true).unwrap().is_some());
            let preview = GetClipboardData(CF_WAVE) as HANDLE;
            assert!(!preview.is_null());
            let p = GlobalLock(preview).cast::<u8>();
            assert!(GlobalSize(preview) >= audio.len());
            assert_eq!(std::slice::from_raw_parts(p, audio.len()), audio);
            GlobalUnlock(preview);
            drop(clip);
            let mut second = 0;
            assert_eq!(AVIGetFromClipboard(&mut second), S_OK);
            assert_eq!(AVIClearClipboard(), S_OK);
            assert_eq!(AVIGetFromClipboard(slot), AVIERR_NODATA);
            assert_eq!(slot.read_unaligned(), 0);
            assert_eq!(AVIGetFromClipboard(null_mut()), AVIERR_BADHANDLE);
            let mut stream = 0;
            assert_eq!(AVIFileGetStream(second, &mut stream, FCC_AUDS, 0), S_OK);
            let mut pcm = [0; 4];
            assert_eq!(
                AVIStreamRead(stream, 0, 4, pcm.as_mut_ptr(), 4, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(&pcm, b"1234");
            AVIStreamRelease(stream);
            AVIFileRelease(second);
        }
    }

    #[test]
    fn indexed_frame_publishes_bgr_dib_and_rgb_palette() {
        assert!(!crate::macos::clipboard_sync_enabled());
        let mut dib = [0u8; 52];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..16].copy_from_slice(&[1, 0, 8, 0]);
        dib[32..36].copy_from_slice(&2u32.to_le_bytes());
        dib[40..48].copy_from_slice(&[0, 0, 0, 0, 9, 13, 77, 0]);
        dib[48..].copy_from_slice(&[1, 0, 1, 0]);
        let (mut v, c) = frame::from_dib(dib.as_ptr(), dib.len()).unwrap();
        v.dw_scale = 1;
        v.dw_rate = 25;
        let bytes = serialize_riff_avi(&[v], &[c], &Default::default(), 0).unwrap();
        let file = insert_file(detached(&bytes).unwrap());
        unsafe {
            assert_eq!(AVIPutFileOnClipboard(file), S_OK);
            AVIFileRelease(file);
            let clip = Clipboard::open().unwrap();
            let pal = GetClipboardData(CF_PALETTE);
            let mut rgb = [0u8; 4];
            assert_eq!(
                crate::misc::gdi32::GetPaletteEntries(pal, 1, 1, rgb.as_mut_ptr()),
                1
            );
            assert_eq!(rgb, [77, 13, 9, 0]);
            let mem = GetClipboardData(CF_DIB) as HANDLE;
            assert!(GlobalSize(mem) >= dib.len());
            let p = GlobalLock(mem).cast::<u8>();
            assert_eq!(std::slice::from_raw_parts(p.add(40), 12), &dib[40..]);
            GlobalUnlock(mem);
            drop(clip);
            assert_eq!(AVIClearClipboard(), S_OK);
        }
    }
}
