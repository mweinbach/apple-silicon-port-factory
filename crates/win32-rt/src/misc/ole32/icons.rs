//! OLE icon presentations. Adapted from Wine 12.0-rc2 dlls/ole32/
//! ole32_main.c, tests/ole2.c and dlls/win32u/cursoricon.c.
//! Copyright 2000 Huw D M Davies for CodeWeavers, 2005 Robert Shearman,
//! 1995 Alexandre Julliard, 1996 Martin Von Loewis, 1997 Alex Korobka,
//! 1998 Turchanov Sergey, 2007 Henri Verbeet, 2009 Vincent Povirk for
//! CodeWeavers, 2016-2017 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Use the same WMF handle store and METAFILEPICT ownership as GDI32
//! and OLE marshaling. These APIs create data without a window or a DC
//! on the user's desktop.

use super::{marshal, registry::checked_filename, CoTaskMemFree, GetClassFile, OleRegGetUserType};
use crate::com::Guid;
use crate::kernel32::{memory::inaccessible, string::wide_to_mb};
use crate::misc::{gdi32 as gdi, shell32};
use crate::strings::to_wide_z;
use crate::types::{err::*, BOOL, FALSE, HANDLE};
use crate::user32::{
    cursor,
    misc::{GetSystemMetrics, SystemParametersInfoW},
};
use std::ptr::null_mut;

const ERROR_INVALID_ICON_HANDLE: u32 = 1414;
const MM_ANISOTROPIC: i32 = 8;
const SRCAND: u32 = 0x0088_00c6;
const SRCINVERT: u32 = 0x0066_0046;
const MFCOMMENT: u16 = 15;
type WinResult<T> = Result<T, u32>;

fn finish(result: WinResult<usize>) -> HANDLE {
    match result {
        Ok(h) => h as HANDLE,
        Err(error) => {
            crate::teb::set_last_error(error);
            null_mut()
        }
    }
}

unsafe fn optional_string(p: *const u16) -> WinResult<Option<Vec<u16>>> {
    if p.is_null() {
        return Ok(None);
    }
    let mut data = checked_filename(p).map_err(|_| ERROR_INVALID_PARAMETER)?;
    data.pop();
    Ok(Some(data))
}

fn ansi(units: &[u16]) -> WinResult<Vec<u8>> {
    // TextOut and MFCOMMENT in a classic WMF have byte counts and use
    // the ANSI code page. Match WideCharToMultiByte's replacement policy.
    let (bytes, _) = unsafe { wide_to_mb(0, 0, units, None) }?;
    if bytes.len() > u16::MAX as usize {
        return Err(ERROR_BAD_LENGTH);
    }
    Ok(bytes)
}

fn word(n: i32) -> WinResult<u16> {
    i16::try_from(n)
        .map(|v| v as u16)
        .map_err(|_| ERROR_BAD_LENGTH)
}

fn words(data: &mut Vec<u8>, values: &[u16]) {
    data.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

struct Metafile {
    bytes: Vec<u8>,
    largest: u32,
}

impl Metafile {
    fn new(font: bool) -> Self {
        let mut bytes = vec![0u8; 18];
        bytes[..6].copy_from_slice(&[1, 0, 9, 0, 0, 3]);
        bytes[10] = u8::from(font);
        Self { bytes, largest: 0 }
    }

    fn record(&mut self, op: u16, fixed: &[u16], extra: &[u8]) {
        // The only variable records are a bounded DIB, LOGFONT16, and
        // byte strings whose lengths fit a WORD. Sizes count 16-bit words.
        let size = (3 + fixed.len() + extra.len().div_ceil(2)) as u32;
        self.largest = self.largest.max(size);
        self.bytes.extend_from_slice(&size.to_le_bytes());
        self.bytes.extend_from_slice(&op.to_le_bytes());
        words(&mut self.bytes, fixed);
        self.bytes.extend_from_slice(extra);
        if extra.len() % 2 != 0 {
            self.bytes.push(0);
        }
    }

    fn comment(&mut self, bytes: &[u8]) -> WinResult<()> {
        let n = u16::try_from(bytes.len()).map_err(|_| ERROR_BAD_LENGTH)?;
        self.record(0x0626, &[MFCOMMENT, n], bytes);
        Ok(())
    }

    fn font(&mut self, lf: &[u8; 92]) -> WinResult<()> {
        let mut font = Vec::with_capacity(50);
        for field in lf[..20].chunks_exact(4) {
            let n = i32::from_le_bytes(field.try_into().unwrap());
            words(&mut font, &[word(n)?]);
        }
        font.extend_from_slice(&lf[20..28]);
        let face: Vec<_> = lf[28..]
            .chunks_exact(2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let name = ansi(&face)?;
        if name.len() >= 32 {
            return Err(ERROR_BAD_LENGTH);
        }
        font.extend_from_slice(&name);
        font.resize(50, 0);
        self.record(0x02fb, &[], &font);
        self.record(0x012d, &[0], &[]);
        Ok(())
    }

    fn text(&mut self, x: i32, y: i32, label: &[u16]) -> WinResult<()> {
        let mut data = ansi(label)?;
        let count = data.len() as u16;
        if count % 2 != 0 {
            data.push(0);
        }
        words(&mut data, &[word(y)?, word(x)?]);
        self.record(0x0521, &[count], &data);
        Ok(())
    }

    fn close(mut self) -> Vec<u8> {
        self.record(0, &[], &[]);
        let count = (self.bytes.len() / 2) as u32;
        self.bytes[6..10].copy_from_slice(&count.to_le_bytes());
        self.bytes[12..16].copy_from_slice(&self.largest.to_le_bytes());
        self.bytes
    }

    fn icon(&mut self, handle: usize, x: i32, width: i32, height: i32) -> WinResult<()> {
        let (w, h, colors, mask, _) =
            cursor::icon_frame(handle).ok_or(ERROR_INVALID_ICON_HANDLE)?;
        let (w, h) = (w as usize, h as usize);
        let stride = w.div_ceil(16) * 2;
        if w == 0
            || h == 0
            || w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(colors.len())
            || stride.checked_mul(h) != Some(mask.len())
        {
            return Err(ERROR_INVALID_ICON_HANDLE);
        }
        let (cx, cy) = (word(width)?, word(height)?);
        let (dx, dy) = (cx as usize, cy as usize);
        let len = dx * dy * 4;
        if len > 16 * 1024 * 1024 {
            return Err(ERROR_BAD_LENGTH);
        }
        // Classic WMF has no AlphaBlend. Encode the two raster operations
        // used by DrawIcon for a metafile DC, including monochrome inversion.
        // Both DIBs are bottom-up, while the USER32 snapshot is top-down.
        let mut dib = vec![0u8; 40 + len];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&width.to_le_bytes());
        dib[8..12].copy_from_slice(&height.to_le_bytes());
        dib[12..16].copy_from_slice(&[1, 0, 32, 0]);
        dib[20..24].copy_from_slice(&(len as u32).to_le_bytes());
        for rop in [SRCAND, SRCINVERT] {
            for (row, line) in dib[40..].chunks_exact_mut(dx * 4).rev().enumerate() {
                let sy = row * h / dy;
                for (col, pixel) in line.chunks_exact_mut(4).enumerate() {
                    let sx = col * w / dx;
                    if rop == SRCAND {
                        let bit = (mask[sy * stride + sx / 8] >> (7 - sx % 8)) & 1;
                        pixel[..3].fill(0u8.wrapping_sub(bit));
                    } else {
                        let start = 4 * (sy * w + sx);
                        pixel[..3].copy_from_slice(&colors[start..start + 3]);
                    }
                }
            }
            self.record(
                0x0f43,
                &[
                    rop as u16,
                    (rop >> 16) as u16,
                    0,
                    cy,
                    cx,
                    0,
                    0,
                    cy,
                    cx,
                    0,
                    word(x)?,
                ],
                &dib,
            );
        }
        Ok(())
    }
}

unsafe fn metafile(
    icon: usize,
    label: Option<&[u16]>,
    source: Option<&[u16]>,
    index: u32,
) -> WinResult<usize> {
    if cursor::icon_only_dimensions(icon).is_none() {
        return Err(ERROR_INVALID_ICON_HANDLE);
    }
    let (cx, cy) = (GetSystemMetrics(11), GetSystemMetrics(12));
    if cx <= 0 || cy <= 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut logfont = [0u8; 92];
    if label.is_some() && SystemParametersInfoW(0x1f, 92, logfont.as_mut_ptr(), 0) == FALSE {
        return Err(ERROR_INVALID_DATA);
    }
    let dc = gdi::CreateCompatibleDC(0);
    if dc == 0 {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let (dpi_x, dpi_y) = (gdi::GetDeviceCaps(dc, 88), gdi::GetDeviceCaps(dc, 90));
    let mut size = gdi::SIZE { cx: 0, cy: 0 };
    let mut measured = true;
    if let Some(text) = label {
        let font = gdi::CreateFontIndirectW(logfont.as_ptr());
        let old = if font != 0 {
            gdi::SelectObject(dc, font)
        } else {
            0
        };
        measured = old != 0
            && gdi::GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size) != FALSE;
        if old != 0 {
            gdi::SelectObject(dc, old);
        }
        if font != 0 {
            gdi::DeleteObject(font);
        }
    }
    gdi::DeleteDC(dc);
    if !measured || dpi_x <= 0 || dpi_y <= 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let width = cx
        .checked_mul(if label.is_some() { 3 } else { 1 })
        .ok_or(ERROR_BAD_LENGTH)?;
    let height = cy.checked_add(size.cy).ok_or(ERROR_BAD_LENGTH)?;
    let mut mf = Metafile::new(label.is_some());
    if label.is_some() {
        mf.font(&logfont)?;
    }
    mf.comment(b"IconOnly\0")?;
    mf.record(0x0103, &[MM_ANISOTROPIC as u16], &[]);
    mf.record(0x020b, &[0, 0], &[]);
    mf.record(0x020c, &[word(height)?, word(width)?], &[]);
    mf.icon(icon, (width - cx) / 2, cx, cy)?;
    if let Some(text) = label {
        mf.text((width - size.cx) / 2, cy, text)?;
    }
    if let Some(source) = source {
        if !source.is_empty() {
            let mut name = ansi(source)?;
            name.push(0);
            mf.comment(&name)?;
        }
        mf.comment(format!("{index}\0").as_bytes())?;
    }
    let himetric = |px: i32, dpi: i32| ((px as i64 * 2540 + dpi as i64 / 2) / dpi as i64) as i32;
    let metrics = [
        MM_ANISOTROPIC,
        himetric(width, dpi_x),
        himetric(height, dpi_y),
    ];
    marshal::create_metafile_pict(metrics, &mf.close())
}

pub unsafe extern "win64" fn OleMetafilePictFromIconAndLabel(
    icon: usize,
    label: *const u16,
    source: *const u16,
    index: u32,
) -> HANDLE {
    finish((|| {
        if icon == 0 {
            return Err(ERROR_INVALID_ICON_HANDLE);
        }
        let label = optional_string(label)?;
        let source = optional_string(source)?;
        metafile(icon, label.as_deref(), source.as_deref(), index)
    })())
}

struct Extracted(usize);

impl Drop for Extracted {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                cursor::DestroyIcon(self.0);
            }
        }
    }
}

unsafe fn user_type(class: &Guid) -> WinResult<Vec<u16>> {
    let mut p = null_mut();
    if OleRegGetUserType(class, 1, &mut p) < 0 || p.is_null() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let text = optional_string(p);
    CoTaskMemFree(p.cast());
    text?.ok_or(ERROR_INVALID_DATA)
}

fn local_path(path: &str) -> WinResult<()> {
    if path.is_empty() || path.ends_with(['\\', '/']) {
        return Err(ERROR_INVALID_NAME);
    }
    let remote = |s: &str| {
        crate::path::is_unc_path(s)
            || crate::path::is_volume_guid_path(s)
            || crate::path::device_name(s).is_some()
            || s.starts_with(r"\\.\")
    };
    if remote(path) || remote(&crate::path::absolute(path)) {
        log::warn!("OLE icon extraction requires a local guest path");
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

// DefaultIcon stores a file name and an optional signed group index.
// A negative number is a resource ID, including -1, which ExtractIconEx
// otherwise treats as a request to count the available icon groups.
unsafe fn class_icon(class: &Guid) -> WinResult<(Extracted, Vec<u16>, u32)> {
    let id = super::guid_string((class as *const Guid).cast());
    let value = shell32::registry_default(
        super::HKEY_CLASSES_ROOT_RAW as HANDLE,
        &format!(r"CLSID\{id}\DefaultIcon"),
    )
    .ok_or(ERROR_FILE_NOT_FOUND)?;
    let (file, group) = match value.rsplit_once(',') {
        Some((file, group)) if !group.contains('"') => (
            file.trim(),
            group
                .trim()
                .parse::<i32>()
                .map_err(|_| ERROR_INVALID_DATA)?,
        ),
        _ => (value.trim(), 0),
    };
    let file = file
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(file);
    if file.contains('"') || file == "%1" {
        return Err(ERROR_INVALID_DATA);
    }
    local_path(file)?;
    let mut path = to_wide_z(file);
    let index = if group < 0 {
        cursor::icon_group_index(path.as_ptr(), group)
            .and_then(|i| i32::try_from(i).ok())
            .ok_or(ERROR_FILE_NOT_FOUND)?
    } else {
        group
    };
    let mut icon = Extracted(0);
    if shell32::ExtractIconExW(path.as_ptr(), index, &mut icon.0, null_mut(), 1) != 1 || icon.0 == 0
    {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    path.pop();
    Ok((icon, path, index as u32))
}

pub unsafe extern "win64" fn OleGetIconOfClass(
    class: *const Guid,
    label: *const u16,
    use_type: BOOL,
) -> HANDLE {
    finish((|| {
        if class.is_null() || inaccessible(class as usize, size_of::<Guid>(), false).is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let class = class.read_unaligned();
        let label = if use_type != FALSE {
            Some(user_type(&class)?)
        } else {
            optional_string(label)?
        };
        let (icon, source, index) = class_icon(&class)?;
        metafile(icon.0, label.as_deref(), Some(&source), index)
    })())
}

pub unsafe extern "win64" fn OleGetIconOfFile(file: *const u16, use_file: BOOL) -> HANDLE {
    finish((|| {
        let units = checked_filename(file).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let name = String::from_utf16(&units[..units.len() - 1]).map_err(|_| ERROR_INVALID_NAME)?;
        local_path(&name)?;
        let mut source = [0u16; 260];
        if units.len() > source.len() {
            return Err(ERROR_BAD_LENGTH);
        }
        let mut class = Guid::ZERO;
        let class_known = GetClassFile(units.as_ptr(), &mut class) >= 0;
        let label = if use_file != FALSE {
            name.rsplit(['\\', '/'])
                .next()
                .unwrap_or(&name)
                .encode_utf16()
                .collect()
        } else if class_known {
            user_type(&class)?
        } else {
            "Document".encode_utf16().collect()
        };
        if class_known {
            if let Ok((icon, path, index)) = class_icon(&class) {
                return metafile(icon.0, Some(&label), Some(&path), index);
            }
        }
        // The shell can extract a file resource directly, follow a file
        // association, or supply its document/application icon. Preserve
        // the actual source and group selected by the shell.
        source[..units.len()].copy_from_slice(&units);
        let mut index = 0u16;
        let icon = Extracted(shell32::ExtractAssociatedIconExW(
            null_mut(),
            source.as_mut_ptr(),
            &mut index,
            null_mut(),
        ));
        if icon.0 == 0 {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        let n = source
            .iter()
            .position(|&u| u == 0)
            .ok_or(ERROR_INVALID_DATA)?;
        metafile(icon.0, Some(&label), Some(&source[..n]), index as u32)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueW};
    use crate::misc::ole32::{self, clipboard::Medium};
    use crate::types::TRUE;
    use std::ptr::null;

    fn records(mut bytes: &[u8]) -> Vec<(u16, &[u8])> {
        assert_eq!(
            bytes.len(),
            2 * u32::from_le_bytes(bytes[6..10].try_into().unwrap()) as usize
        );
        let expected = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        bytes = &bytes[18..];
        let mut out = Vec::new();
        let mut largest = 0;
        while !bytes.is_empty() {
            let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            assert!(len >= 3);
            largest = largest.max(len);
            let (record, rest) = bytes.split_at(2 * len);
            out.push((
                u16::from_le_bytes(record[4..6].try_into().unwrap()),
                &record[6..],
            ));
            bytes = rest;
        }
        assert_eq!(out.last().unwrap().0, 0);
        assert_eq!(largest, expected);
        out
    }

    unsafe fn inspect(h: HANDLE, expected: Option<&[u8]>) -> Vec<Vec<u8>> {
        assert!(!h.is_null(), "GetLastError {}", crate::teb::last_error());
        let ([mode, width, height], file) = marshal::read_metafile_pict(h as usize).unwrap();
        assert_eq!(mode, MM_ANISOTROPIC);
        assert!(width > 0 && height > 0);
        let bytes = gdi::metafile_bits(file).unwrap();
        let commands = records(&bytes);
        assert_eq!(commands.iter().filter(|r| r.0 == 0x0f43).count(), 2);
        let text = commands.iter().find(|r| r.0 == 0x0521).map(|r| {
            let n = u16::from_le_bytes(r.1[..2].try_into().unwrap()) as usize;
            &r.1[2..2 + n]
        });
        assert_eq!(text, expected);
        let comments = commands
            .iter()
            .filter(|r| r.0 == 0x0626)
            .map(|r| {
                assert_eq!(&r.1[..2], &MFCOMMENT.to_le_bytes());
                let n = u16::from_le_bytes(r.1[2..4].try_into().unwrap()) as usize;
                assert_eq!(r.1.len(), 4 + n.next_multiple_of(2));
                r.1[4..4 + n].to_vec()
            })
            .collect();
        let mut medium = Medium {
            tymed: ole32::TYMED_MFPICT,
            data: h,
            release: null_mut(),
        };
        ole32::ReleaseStgMedium((&mut medium as *mut Medium).cast());
        assert!(gdi::metafile_bits(file).is_none());
        comments
    }

    #[test]
    fn icon_wmf_abi_optional_text_checked_handles_and_source_records() {
        let make: unsafe extern "win64" fn(usize, *const u16, *const u16, u32) -> HANDLE =
            OleMetafilePictFromIconAndLabel;
        let by_class: unsafe extern "win64" fn(*const Guid, *const u16, BOOL) -> HANDLE =
            OleGetIconOfClass;
        let by_file: unsafe extern "win64" fn(*const u16, BOOL) -> HANDLE = OleGetIconOfFile;
        for (name, addr) in [
            ("OleMetafilePictFromIconAndLabel", make as *const ()),
            ("OleGetIconOfClass", by_class as *const ()),
            ("OleGetIconOfFile", by_file as *const ()),
        ] {
            assert_eq!(crate::lookup("ole32.dll", name), Some(addr));
        }
        unsafe {
            assert!(make(0, null(), null(), 0).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_ICON_HANDLE);
            assert!(by_class(null(), null(), FALSE).is_null());
            assert!(by_file(null(), FALSE).is_null());
            assert!(by_file(to_wide_z(r"\\example.invalid\share\file").as_ptr(), TRUE).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            let icon = cursor::LoadIconW(null_mut(), 32512usize as *const u16);
            assert_ne!(icon, 0);
            assert!(make(icon, std::ptr::dangling(), null(), 0).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let comments = inspect(make(icon, null(), null(), 4), None);
            assert_eq!(comments, vec![b"IconOnly\0".to_vec()]);
            let mut bytes = vec![0u8];
            bytes.extend(to_wide_z("abc").into_iter().flat_map(u16::to_le_bytes));
            let source = to_wide_z(r"C:\icons.dll");
            let h = make(
                icon,
                bytes.as_ptr().add(1).cast(),
                source.as_ptr(),
                u32::MAX,
            );
            assert_eq!(
                inspect(h, Some(b"abc")),
                vec![
                    b"IconOnly\0".to_vec(),
                    b"C:\\icons.dll\0".to_vec(),
                    b"4294967295\0".to_vec()
                ]
            );
            assert!(cursor::icon_only_dimensions(icon).is_some());
        }
    }

    #[test]
    fn icon_wmf_playback_respects_mask_xor_and_borrowed_icon_lifetime() {
        unsafe {
            let mask = [0x40, 0];
            let xor = [0x33, 0x22, 0x11, 0, 0, 0, 0, 0];
            let icon = cursor::CreateIcon(null_mut(), 2, 1, 1, 32, mask.as_ptr(), xor.as_ptr());
            assert_ne!(icon, 0);
            let h = OleMetafilePictFromIconAndLabel(icon, null(), null(), 0);
            assert_eq!(cursor::DestroyIcon(icon), TRUE);
            assert!(OleMetafilePictFromIconAndLabel(icon, null(), null(), 0).is_null());
            let (_, file) = marshal::read_metafile_pict(h as usize).unwrap();
            let dc = gdi::CreateCompatibleDC(0);
            let (w, hgt) = (GetSystemMetrics(11), GetSystemMetrics(12));
            let bitmap = gdi::CreateCompatibleBitmap(dc, w, hgt);
            let old = gdi::SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            assert_ne!(gdi::SetMapMode(dc, MM_ANISOTROPIC), 0);
            assert_eq!(gdi::SetWindowExtEx(dc, w, hgt, null_mut()), TRUE);
            assert_eq!(gdi::SetViewportExtEx(dc, w, hgt, null_mut()), TRUE);
            assert_eq!(gdi::SetPixel(dc, w - 2, 1, 0x234567), 0x234567);
            assert_eq!(gdi::PlayMetaFile(dc, file), TRUE);
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0x332211);
            assert_eq!(gdi::GetPixel(dc, w - 2, 1), 0x234567);
            gdi::SelectObject(dc, old);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            marshal::free_metafile_pict(h as usize).unwrap();
        }
    }

    #[test]
    fn local_class_default_icon_and_file_label_selection() {
        unsafe {
            let key = ole32::HKEY_CLASSES_ROOT_RAW as HANDLE;
            let id = Guid::from_bytes(crate::misc::new_guid());
            assert!(OleGetIconOfClass(&id, null(), FALSE).is_null());
            let path = to_wide_z(&format!(
                r"CLSID\{}",
                ole32::guid_string((&id as *const Guid).cast())
            ));
            let (mut class, mut disposition) = (null_mut(), 0);
            assert_eq!(
                RegCreateKeyExW(
                    key,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0x2001f,
                    null_mut(),
                    &mut class,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            let set = |sub: &str, value: &str| {
                assert_eq!(
                    RegSetValueW(
                        class,
                        to_wide_z(sub).as_ptr(),
                        1,
                        to_wide_z(value).as_ptr(),
                        0
                    ),
                    0
                );
            };
            set("", "Registered Type");
            set("DefaultIcon", "\"shell32.dll\", 1");
            let custom = to_wide_z("Custom");
            let mut storage = [0u8; 17];
            let unaligned = storage.as_mut_ptr().add(1).cast::<Guid>();
            unaligned.write_unaligned(id);
            let type_label = OleGetIconOfClass(unaligned, null(), TRUE);
            let explicit = OleGetIconOfClass(&id, custom.as_ptr(), FALSE);
            set("DefaultIcon", "shell32.dll,bad-index");
            let bad = OleGetIconOfClass(&id, null(), FALSE);
            RegCloseKey(class);
            assert_eq!(RegDeleteTreeW(key, path.as_ptr()), 0);
            assert!(bad.is_null());
            let comments = inspect(type_label, Some(b"Registered Type"));
            assert_eq!(&comments[1], b"shell32.dll\0");
            assert_eq!(&comments[2], b"1\0");
            inspect(explicit, Some(b"Custom"));
            let name = to_wide_z(r"C:\ole-test\sample.olewmfmissing");
            inspect(OleGetIconOfFile(name.as_ptr(), FALSE), Some(b"Document"));
            inspect(
                OleGetIconOfFile(name.as_ptr(), TRUE),
                Some(b"sample.olewmfmissing"),
            );
        }
    }
}
