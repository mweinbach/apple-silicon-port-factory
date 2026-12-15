//! Retail `PACKTHEM_VERSION == 4` visual-style animation duration reader
//! (`CMAP/CMAP` + `AMAP/AMAP`), read data-only from the active `ThemeManager`
//! guest PE on the fixed guest VFS.
//!
//! # Primary factual format & ABI evidence (static read-only PE + PDB inspection)
//! Corroborated on retail x64 `uDWM.dll` `10.0.26100.1000` (`uDWM.pdb`) and
//! retail x64 `uxtheme.dll` `10.0.26100` (`uxtheme.pdb`):
//!
//! - `uDWM.dll` `CDesktopManager::LoadTheme` (`0x4b0b8`):
//!   opens the active visual style's `"Animations"` class via
//!   `OpenThemeData(NULL, L"Animations")`.
//! - `uDWM.dll` `GetAnimationDuration(int part, int state, DWORD* out)` (`0x5b994`):
//!   reads `TAP_TRANSFORMCOUNT` (`prop = 1`, offset `+4` in `s_rgPropertyFieldTbl`),
//!   returns `0` when count is `0`, and otherwise iterates `0..count` calling
//!   `GetThemeAnimationTransform` and computing the unsigned maximum of wrapping
//!   32-bit `dwStartTime (+8) + dwDurationTime (+12)` (`0x5babb..0x5bb08`).
//! - `uxtheme.dll` `LoadThemeLibrary` (`0x1f95a..0x1fa96`):
//!   requires `("PACKTHEM_VERSION", Id(1))` to be exactly 2 bytes equal to `4i16`
//!   LE (`&[4, 0]`). Legacy XP/Wine v3 (`&[3, 0]`) is rejected here; `999`
//!   (`0x3e7`) routes to `ReviseVersionIfNecessary` (`0x60fec`), which
//!   unconditionally returns `E_UNEXPECTED` (`0x8000FFFF`) in retail and fails
//!   with `ERROR_BAD_FORMAT`.
//! - `uxtheme.dll` `CVSUnpack::Initialize` (`0x1e373..0x1e5ca`) & `_FindClass` (`0x48bd8`):
//!   reads `("CMAP", "CMAP")` as a sequence of non-empty NUL-terminated UTF-16LE
//!   class names, each entry advancing by `((chars * 2 + 2) + 7) & !7`, matched
//!   ASCII case-insensitively (`AsciiStrCmpI`).
//! - `uxtheme.dll` `CVSUnpack::LoadAnimationDataMap` (`0x1fbec..0x1fdf8`) &
//!   `_AddVSDataRecord` (`0x212f8..0x21513`, table `0x71f04` entry `[26]`):
//!   reads `("AMAP", "AMAP")` as 8-byte aligned records starting with an 8-DWORD
//!   (32-byte) `_VSRECORD` header:
//!   `{ symbol (20000), type (241), classIdx, part, state, resID (0 = inline), reserved, len }`.
//!   Record stride is `((32 + (resID == 0 ? len : 0)) + 7) & !7`. Entry `[26]` has
//!   a `NULL` external resource loader, so animation payloads must be inline (`resID == 0`).
//! - `uxtheme.dll` `GetThemeAnimationProperty` (`0x157bd..0x158fb`) &
//!   `GetThemeAnimationTransform` (`0x385cc..0x387e4`, table `0x723f4`):
//!   clamps `part <= 0 -> 0` and `state <= 0 -> 0`, resolves `(part, state)` ->
//!   `(part, 0)` -> `(0, 0)` via jump tables and `TMT_JUMPTOPARENT`, validates
//!   payload `{ cbTotal, offProp, offTransforms }` with `cbTotal <= record_len`,
//!   reads `count` at `offProp + 4`, and walks transforms aligned to 8 bytes with
//!   actual byte sizes: `0 | 1 | 256 | 257 => 44`, `2 => 28`, `3 => 52`,
//!   `258..=260 => 56`.

use super::{read_file, Selection};
use crate::user32::resources::{
    Name::{Id, Text},
    Resources,
};

/// Retail `uxtheme.dll` `LoadThemeLibrary` (`0x1f9d9..0x1f9f7`) requires exact
/// 2-byte `PACKTHEM_VERSION` resource equal to `4`.
const PACKTHEM_VERSION_V4: [u8; 2] = 4u16.to_le_bytes();

/// Retail `uDWM.dll` `CDesktopManager::LoadTheme` (`0x4b0b8`) class name.
const ANIMATIONS_CLASS: &str = "Animations";

/// `_VSRECORD` header size (8 DWORDs) and `TMT_ANIMATION` / `TMT_ANIMATIONDATA`
/// identifiers from `uxtheme.dll` `0x71f04` entry `[26]`.
const VSRECORD_HEADER_BYTES: usize = 32;
const SYMBOL_ANIMATION: u32 = 20_000;
const TYPE_ANIMATION_DATA: u32 = 241;

/// Animation payload header `{ cbTotal, offProp, offTransforms }` (3 DWORDs).
const PAYLOAD_HEADER_BYTES: usize = 12;

/// Minimum bytes at `offProp` to read `TAP_TRANSFORMCOUNT` at `+4` (`s_rgPropertyFieldTbl[1]`).
const PROP_MIN_BYTES: usize = 8;

/// Smallest valid `TA_TRANSFORM` actual byte size (`TATT_OPACITY` = 28) and its
/// 8-byte aligned stride (`32`).
const MIN_TRANSFORM_ACTUAL_BYTES: usize = 28;
const MIN_TRANSFORM_STRIDE_BYTES: usize = 32;

#[inline]
fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    read_u32_le(bytes, offset).map(|v| v as i32)
}

#[inline]
fn align8(value: usize) -> Option<usize> {
    Some(value.checked_add(7)? & !7)
}

/// Retail `uxtheme.dll` `CTransformSerializer::GetTransformActualSize` (`0x387ac`,
/// 9-entry table at `0x723f4`).
#[inline]
fn transform_actual_size(transform_type: u32) -> Option<usize> {
    match transform_type {
        0 | 1 | 256 | 257 => Some(44),
        2 => Some(28),
        3 => Some(52),
        258..=260 => Some(56),
        _ => None,
    }
}

/// Validates `CMAP/CMAP` and returns `(animations_class_idx, class_count)`.
fn parse_cmap_animations_class(cmap: &[u8]) -> Option<(i32, usize)> {
    if cmap.is_empty() {
        return None;
    }
    let target = ANIMATIONS_CLASS.as_bytes();
    let mut pos = 0usize;
    let mut count = 0usize;
    let mut animations_idx: Option<i32> = None;

    while pos < cmap.len() {
        let mut units = 0usize;
        let mut matches_target = true;
        let mut found_nul = false;
        let mut scan = pos;

        while let Some(unit) = read_u16_le(cmap, scan) {
            scan = scan.checked_add(2)?;
            if unit == 0 {
                found_nul = true;
                break;
            }
            if matches_target {
                matches_target = units < target.len()
                    && unit <= 0x7f
                    && (unit as u8).eq_ignore_ascii_case(&target[units]);
            }
            units = units.checked_add(1)?;
        }

        // Retail CVSUnpack::Initialize (0x1e435) rejects empty class names; an
        // unterminated trailing string is likewise malformed.
        if !found_nul || units == 0 {
            return None;
        }

        let idx = i32::try_from(count).ok()?;
        if matches_target && units == target.len() && animations_idx.is_none() {
            animations_idx = Some(idx);
        }
        count = count.checked_add(1)?;

        let byte_len_with_nul = units.checked_mul(2)?.checked_add(2)?;
        let step = align8(byte_len_with_nul)?;
        match pos.checked_add(step) {
            Some(next) if next < cmap.len() => pos = next,
            _ => break,
        }
    }

    Some((animations_idx?, count))
}

/// Scans `AMAP/AMAP` and returns the highest-priority inline `Animations`
/// payload matching `(part, state)` -> `(part, 0)` -> `(0, 0)`.
fn find_animation_payload(
    amap: &[u8],
    animations_class: i32,
    class_count: usize,
    part: i32,
    state: i32,
) -> Option<&[u8]> {
    if amap.is_empty() {
        return None;
    }
    let want_part = part.max(0);
    let want_state = state.max(0);

    let mut exact: Option<&[u8]> = None;
    let mut part_base: Option<&[u8]> = None;
    let mut class_base: Option<&[u8]> = None;
    let mut pos = 0usize;

    while pos < amap.len() {
        if amap.len() - pos < VSRECORD_HEADER_BYTES {
            return None;
        }
        let symbol = read_u32_le(amap, pos)?;
        let ty = read_u32_le(amap, pos + 4)?;
        let rec_class = read_i32_le(amap, pos + 8)?;
        let rec_part = read_i32_le(amap, pos + 12)?;
        let rec_state = read_i32_le(amap, pos + 16)?;
        let res_id = read_u32_le(amap, pos + 20)?;
        let _reserved = read_u32_le(amap, pos + 24)?;
        let data_len_i32 = read_i32_le(amap, pos + 28)?;

        if rec_class < 0 || (rec_class as usize) >= class_count {
            return None;
        }

        let inline_len = if res_id == 0 {
            usize::try_from(data_len_i32).ok()?
        } else {
            0
        };
        let payload_start = pos.checked_add(VSRECORD_HEADER_BYTES)?;
        let payload_end = payload_start.checked_add(inline_len)?;
        let payload = amap.get(payload_start..payload_end)?;

        if rec_class == animations_class && symbol == SYMBOL_ANIMATION && ty == TYPE_ANIMATION_DATA
        {
            if res_id != 0 {
                return None;
            }
            if rec_part >= 0 && rec_state >= 0 {
                if rec_part == want_part && rec_state == want_state {
                    exact.get_or_insert(payload);
                } else if rec_part == want_part && rec_state == 0 {
                    part_base.get_or_insert(payload);
                } else if rec_part == 0 && rec_state == 0 {
                    class_base.get_or_insert(payload);
                }
            }
        }

        let step = align8(VSRECORD_HEADER_BYTES.checked_add(inline_len)?)?;
        match pos.checked_add(step) {
            Some(next) if next < amap.len() => pos = next,
            _ => break,
        }
    }

    exact.or(part_base).or(class_base)
}

/// Parses an inline `TMT_ANIMATION` (`20000`/`241`) payload and computes the
/// unsigned maximum of wrapping `start (+8) + duration (+12)` across all transforms.
fn parse_animation_payload_duration(payload: &[u8]) -> Option<u32> {
    if payload.len() < PAYLOAD_HEADER_BYTES {
        return None;
    }
    let cb_total = read_u32_le(payload, 0)? as usize;
    let off_prop = read_u32_le(payload, 4)? as usize;
    let off_transforms = read_u32_le(payload, 8)? as usize;

    if cb_total < PAYLOAD_HEADER_BYTES || cb_total > payload.len() {
        return None;
    }
    if off_prop < PAYLOAD_HEADER_BYTES || off_prop.checked_add(PROP_MIN_BYTES)? > cb_total {
        return None;
    }
    if off_transforms > cb_total {
        return None;
    }

    let count = read_u32_le(payload, off_prop.checked_add(4)?)? as usize;
    if count == 0 {
        return Some(0);
    }
    if off_transforms < PAYLOAD_HEADER_BYTES {
        return None;
    }

    let min_transform_bytes = (count - 1)
        .checked_mul(MIN_TRANSFORM_STRIDE_BYTES)?
        .checked_add(MIN_TRANSFORM_ACTUAL_BYTES)?;
    if off_transforms.checked_add(min_transform_bytes)? > cb_total {
        return None;
    }

    let mut cursor = off_transforms;
    let mut max_end = 0u32;
    for i in 0..count {
        let ty = read_u32_le(payload, cursor)?;
        let actual_size = transform_actual_size(ty)?;
        let end = cursor.checked_add(actual_size)?;
        if end > cb_total {
            return None;
        }
        let start = read_u32_le(payload, cursor + 8)?;
        let duration = read_u32_le(payload, cursor + 12)?;
        max_end = max_end.max(start.wrapping_add(duration));
        if i + 1 < count {
            let stride = align8(actual_size)?;
            cursor = cursor.checked_add(stride)?;
        }
    }

    Some(max_end)
}

fn animation_duration_from_resources(resources: &Resources, part: i32, state: i32) -> Option<u32> {
    if resources.get(Text("PACKTHEM_VERSION"), Id(1)) != Some(&PACKTHEM_VERSION_V4[..]) {
        return None;
    }
    let cmap = resources.get(Text("CMAP"), Text("CMAP"))?;
    let amap = resources.get(Text("AMAP"), Text("AMAP"))?;
    let (animations_class, class_count) = parse_cmap_animations_class(cmap)?;
    let payload = find_animation_payload(amap, animations_class, class_count, part, state)?;
    parse_animation_payload_duration(payload)
}

/// Computes the animation duration in milliseconds for `(part, state)` from the
/// active `ThemeManager` guest visual-style PE (`PACKTHEM_VERSION == 4`,
/// `CMAP/CMAP`, `AMAP/AMAP`), opened data-only via the fixed guest VFS.
///
/// Returns `None` when theming is inactive, the configured style file is absent
/// or not a valid v4 style, or `(part, state)` has no valid animation entry.
/// Preserves the calling thread's Win32 last-error value.
pub(crate) fn animation_duration(part: i32, state: i32) -> Option<u32> {
    let saved_err = crate::teb::last_error();
    let result = (|| {
        let selection = Selection::configured(true)?;
        let resources = read_file(&selection.file).ok()?;
        animation_duration_from_resources(&resources, part, state)
    })();
    crate::teb::set_last_error(saved_err);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32 as reg;
    use crate::kernel32::{file, threads::CloseHandle};
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, HANDLE, INVALID_HANDLE_VALUE};
    use crate::user32::{resources::Name, TEST_SERIAL};
    use std::ptr::null_mut;

    const THEME_MANAGER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\ThemeManager";
    const HKCU_ROOT: HANDLE = 0x8000_0001usize as HANDLE;

    fn put_u16(buf: &mut [u8], offset: usize, value: u16) {
        buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(buf: &mut [u8], offset: usize, value: u32) {
        buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn utf16_bytes(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn encode_res_name(buf: &mut Vec<u8>, name: Name<'_>) -> u32 {
        match name {
            Id(n) => u32::from(n),
            Text(s) => {
                let offset = buf.len() as u32;
                buf.extend((s.encode_utf16().count() as u16).to_le_bytes());
                buf.extend(utf16_bytes(s));
                0x8000_0000 | offset
            }
        }
    }

    /// Builds a minimal data-only PE32+ image containing the given resource tree.
    fn build_pe_image(groups: Vec<(Name<'_>, Vec<(Name<'_>, Vec<u8>)>)>) -> Vec<u8> {
        let named_groups = groups
            .iter()
            .filter(|(kind, _)| matches!(kind, Text(_)))
            .count() as u16;
        let id_groups = (groups.len() as u16).saturating_sub(named_groups);

        let mut rsrc = vec![0u8; 16 + groups.len() * 8];
        put_u16(&mut rsrc, 12, named_groups);
        put_u16(&mut rsrc, 14, id_groups);

        for (i, (kind, entries)) in groups.into_iter().enumerate() {
            let key = encode_res_name(&mut rsrc, kind);
            let subdir = rsrc.len();
            put_u32(&mut rsrc, 16 + i * 8, key);
            put_u32(&mut rsrc, 20 + i * 8, subdir as u32 | 0x8000_0000);

            let named_entries = entries
                .iter()
                .filter(|(name, _)| matches!(name, Text(_)))
                .count() as u16;
            let id_entries = (entries.len() as u16).saturating_sub(named_entries);

            rsrc.resize(subdir + 16 + entries.len() * 8, 0);
            put_u16(&mut rsrc, subdir + 12, named_entries);
            put_u16(&mut rsrc, subdir + 14, id_entries);

            for (j, (entry_name, payload)) in entries.into_iter().enumerate() {
                let ekey = encode_res_name(&mut rsrc, entry_name);
                let lang = rsrc.len();
                put_u32(&mut rsrc, subdir + 16 + j * 8, ekey);
                put_u32(&mut rsrc, subdir + 20 + j * 8, lang as u32 | 0x8000_0000);
                rsrc.resize(lang + 40, 0);
                put_u32(&mut rsrc, lang + 12, 1 << 16);
                put_u32(&mut rsrc, lang + 20, (lang + 24) as u32);
                put_u32(&mut rsrc, lang + 24, (lang + 40) as u32 + 0x1000);
                put_u32(&mut rsrc, lang + 28, payload.len() as u32);
                rsrc.extend(payload);
            }
        }

        let mut pe = vec![0u8; 512];
        pe[..2].copy_from_slice(b"MZ");
        put_u32(&mut pe, 60, 64);
        pe[64..66].copy_from_slice(b"PE");
        put_u32(&mut pe, 68, 0x0001_8664); // Machine = AMD64, NumberOfSections = 1
        put_u32(&mut pe, 84, 240); // SizeOfOptionalHeader = 240
        put_u32(&mut pe, 88, 0x20b); // PE32+
        put_u32(&mut pe, 88 + 56, 0x1000 + rsrc.len() as u32);
        put_u32(&mut pe, 88 + 108, 16);
        put_u32(&mut pe, 88 + 128, 0x1000);
        put_u32(&mut pe, 88 + 132, rsrc.len() as u32);
        put_u32(&mut pe, 328 + 12, 0x1000);
        put_u32(&mut pe, 328 + 16, rsrc.len() as u32);
        put_u32(&mut pe, 328 + 20, 512);
        pe.extend(rsrc);
        pe
    }

    fn build_cmap(classes: &[&str], pad_last: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, name) in classes.iter().enumerate() {
            out.extend(utf16_bytes(name));
            out.extend(0u16.to_le_bytes());
            if pad_last || i + 1 < classes.len() {
                let aligned = align8(out.len()).unwrap();
                out.resize(aligned, 0);
            }
        }
        out
    }

    fn build_transform(ty: u32, start: u32, duration: u32) -> Vec<u8> {
        let size = transform_actual_size(ty).expect("known transform type");
        let mut out = vec![0u8; size];
        put_u32(&mut out, 0, ty);
        put_u32(&mut out, 4, 1); // dwTimingFunctionId
        put_u32(&mut out, 8, start);
        put_u32(&mut out, 12, duration);
        out
    }

    fn build_payload(transforms: &[(u32, u32, u32)], pad_last: bool) -> Vec<u8> {
        let prop_offset = 12u32;
        let prop_len = 36usize; // 9 DWORDs matching s_rgPropertyFieldTbl
        let transforms_offset = prop_offset + prop_len as u32;

        let mut body = vec![0u8; PAYLOAD_HEADER_BYTES + prop_len];
        put_u32(&mut body, 4, prop_offset);
        put_u32(&mut body, 8, transforms_offset);
        put_u32(&mut body, prop_offset as usize + 4, transforms.len() as u32);

        for (i, &(ty, start, duration)) in transforms.iter().enumerate() {
            let chunk = build_transform(ty, start, duration);
            body.extend(&chunk);
            if pad_last || i + 1 < transforms.len() {
                let stride = align8(chunk.len()).unwrap();
                body.resize(body.len() + (stride - chunk.len()), 0);
            }
        }
        let total = body.len() as u32;
        put_u32(&mut body, 0, total);
        body
    }

    struct AmapRec<'a> {
        symbol: u32,
        ty: u32,
        class_idx: i32,
        part: i32,
        state: i32,
        res_id: u32,
        reserved: u32,
        payload: &'a [u8],
    }

    fn build_amap(records: &[AmapRec<'_>], pad_last: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, rec) in records.iter().enumerate() {
            let start = out.len();
            out.resize(start + VSRECORD_HEADER_BYTES, 0);
            put_u32(&mut out, start, rec.symbol);
            put_u32(&mut out, start + 4, rec.ty);
            put_u32(&mut out, start + 8, rec.class_idx as u32);
            put_u32(&mut out, start + 12, rec.part as u32);
            put_u32(&mut out, start + 16, rec.state as u32);
            put_u32(&mut out, start + 20, rec.res_id);
            put_u32(&mut out, start + 24, rec.reserved);
            put_u32(&mut out, start + 28, rec.payload.len() as u32);
            if rec.res_id == 0 {
                out.extend(rec.payload);
            }
            if pad_last || i + 1 < records.len() {
                let aligned = align8(out.len()).unwrap();
                out.resize(aligned, 0);
            }
        }
        out
    }

    fn make_v4_resources(
        version: Option<&[u8]>,
        cmap: Option<Vec<u8>>,
        amap: Option<Vec<u8>>,
    ) -> Resources {
        let mut groups = Vec::new();
        if let Some(amap_bytes) = amap {
            groups.push((Text("AMAP"), vec![(Text("AMAP"), amap_bytes)]));
        }
        if let Some(cmap_bytes) = cmap {
            groups.push((Text("CMAP"), vec![(Text("CMAP"), cmap_bytes)]));
        }
        if let Some(ver_bytes) = version {
            groups.push((Text("PACKTHEM_VERSION"), vec![(Id(1), ver_bytes.to_vec())]));
        }
        let pe = build_pe_image(groups);
        Resources::from_bytes(&pe).expect("valid PE resource image")
    }

    unsafe fn read_tm_value(name: &str) -> Option<String> {
        let subkey = to_wide_z(THEME_MANAGER_KEY);
        let mut buf = [0u16; 260];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        let rc = reg::RegGetValueW(
            HKCU_ROOT,
            subkey.as_ptr(),
            to_wide_z(name).as_ptr(),
            2,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        );
        if rc != 0 || bytes % 2 != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0)?;
        String::from_utf16(&buf[..len]).ok()
    }

    unsafe fn write_tm_values(values: &[(&str, Option<&str>)]) {
        let mut key = null_mut();
        if reg::RegCreateKeyExW(
            HKCU_ROOT,
            to_wide_z(THEME_MANAGER_KEY).as_ptr(),
            0,
            null_mut(),
            0,
            2, // KEY_SET_VALUE
            null_mut(),
            &mut key,
            null_mut(),
        ) == 0
        {
            for &(name, val) in values {
                let wname = to_wide_z(name);
                if let Some(v) = val {
                    let data = to_wide_z(v);
                    reg::RegSetValueExW(
                        key,
                        wname.as_ptr(),
                        0,
                        1, // REG_SZ
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32,
                    );
                } else {
                    reg::RegDeleteValueW(key, wname.as_ptr());
                }
            }
            reg::RegCloseKey(key);
        }
    }

    struct ThemeManagerGuard {
        prior: [(&'static str, Option<String>); 4],
    }

    impl ThemeManagerGuard {
        unsafe fn save() -> Self {
            Self {
                prior: [
                    ("ThemeActive", read_tm_value("ThemeActive")),
                    ("DllName", read_tm_value("DllName")),
                    ("ColorName", read_tm_value("ColorName")),
                    ("SizeName", read_tm_value("SizeName")),
                ],
            }
        }
    }

    impl Drop for ThemeManagerGuard {
        fn drop(&mut self) {
            unsafe {
                let refs: Vec<(&str, Option<&str>)> =
                    self.prior.iter().map(|(k, v)| (*k, v.as_deref())).collect();
                write_tm_values(&refs);
            }
        }
    }

    unsafe fn write_guest_file(path: &str, bytes: &[u8]) {
        let wpath = to_wide_z(path);
        let h = file::CreateFileW(
            wpath.as_ptr(),
            0x4000_0000, // GENERIC_WRITE
            0,
            null_mut(),
            2,    // CREATE_ALWAYS
            0x80, // FILE_ATTRIBUTE_NORMAL
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_ne!(
            file::WriteFile(
                h,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                &mut written,
                null_mut(),
            ),
            FALSE
        );
        assert_eq!(written as usize, bytes.len());
        assert_ne!(CloseHandle(h), FALSE);
    }

    #[test]
    fn all_nine_transform_types_alignment_zero_count_and_wrapping_max() {
        // Verify every actual byte size from uxtheme.dll 0x723f4.
        for &(ty, expected_size) in &[
            (0u32, 44usize),
            (1, 44),
            (2, 28),
            (3, 52),
            (256, 44),
            (257, 44),
            (258, 56),
            (259, 56),
            (260, 56),
        ] {
            assert_eq!(transform_actual_size(ty), Some(expected_size));
        }
        assert_eq!(transform_actual_size(4), None);
        assert_eq!(transform_actual_size(255), None);
        assert_eq!(transform_actual_size(261), None);

        // Chain all 9 transform types in one payload (both unpadded and padded last transform).
        let specs = [
            (0u32, 10u32, 50u32), // end 60
            (1, 20, 80),          // end 100
            (2, 30, 90),          // end 120
            (3, 40, 110),         // end 150
            (256, 50, 150),       // end 200
            (257, 15, 25),        // end 40
            (258, 70, 260),       // end 330
            (259, 5, 10),         // end 15
            (260, 100, 250),      // end 350 (max)
        ];
        let padded = build_payload(&specs, true);
        let unpadded_last = build_payload(&specs, false);
        assert_eq!(parse_animation_payload_duration(&padded), Some(350));
        assert_eq!(parse_animation_payload_duration(&unpadded_last), Some(350));

        // Zero transforms yields 0 ms (uDWM 0x5ba15..0x5ba1c -> 0x5bb01).
        let empty = build_payload(&[], true);
        assert_eq!(parse_animation_payload_duration(&empty), Some(0));

        // Exact 32-bit unsigned wrapping arithmetic (uDWM 0x5babb..0x5bb08).
        let wrap_small = build_payload(&[(2, 0xffff_fff0, 0x20), (0, 100, 200)], false);
        assert_eq!(parse_animation_payload_duration(&wrap_small), Some(300));

        let wrap_only = build_payload(&[(2, 0xffff_fff0, 0x20)], false);
        assert_eq!(parse_animation_payload_duration(&wrap_only), Some(0x10));

        let wrap_large = build_payload(&[(2, 0xffff_ff00, 0x50), (0, 10, 20)], false);
        assert_eq!(
            parse_animation_payload_duration(&wrap_large),
            Some(0xffff_ff50)
        );
    }

    #[test]
    fn cmap_amap_case_insensitive_fallback_skipping_and_first_match_wins() {
        let cmap = build_cmap(&["TimingFunction", "Button", "aNiMaTiOnS", "Window"], false);
        let timing_blob = vec![0x11u8; 20];
        let exact_first = build_payload(&[(0, 50, 200), (2, 10, 90)], false); // 250
        let exact_dup = build_payload(&[(2, 0, 999)], true); // must lose to first
        let part_fallback = build_payload(&[(3, 25, 125)], true); // 150
        let class_fallback = build_payload(&[(258, 0, 75)], true); // 75

        let amap = build_amap(
            &[
                AmapRec {
                    symbol: 20_100,
                    ty: 242,
                    class_idx: 0,
                    part: 1,
                    state: 0,
                    res_id: 0,
                    reserved: 0,
                    payload: &timing_blob,
                },
                // Non-animation record with external resID != 0 skips only the 32-byte header.
                AmapRec {
                    symbol: 3001,
                    ty: 206,
                    class_idx: 1,
                    part: 1,
                    state: 1,
                    res_id: 7,
                    reserved: 0,
                    payload: &[],
                },
                AmapRec {
                    symbol: SYMBOL_ANIMATION,
                    ty: TYPE_ANIMATION_DATA,
                    class_idx: 2,
                    part: 0,
                    state: 0,
                    res_id: 0,
                    reserved: 0xdead_beef,
                    payload: &class_fallback,
                },
                AmapRec {
                    symbol: SYMBOL_ANIMATION,
                    ty: TYPE_ANIMATION_DATA,
                    class_idx: 2,
                    part: 93,
                    state: 0,
                    res_id: 0,
                    reserved: 0,
                    payload: &part_fallback,
                },
                AmapRec {
                    symbol: SYMBOL_ANIMATION,
                    ty: TYPE_ANIMATION_DATA,
                    class_idx: 2,
                    part: 93,
                    state: 1,
                    res_id: 0,
                    reserved: 0,
                    payload: &exact_first,
                },
                AmapRec {
                    symbol: SYMBOL_ANIMATION,
                    ty: TYPE_ANIMATION_DATA,
                    class_idx: 2,
                    part: 93,
                    state: 1,
                    res_id: 0,
                    reserved: 0,
                    payload: &exact_dup,
                },
            ],
            false,
        );

        let res = make_v4_resources(Some(&PACKTHEM_VERSION_V4), Some(cmap), Some(amap));
        // Exact match beats part/class fallbacks and duplicate later record.
        assert_eq!(animation_duration_from_resources(&res, 93, 1), Some(250));
        // Missing state falls back to (part, 0).
        assert_eq!(animation_duration_from_resources(&res, 93, 2), Some(150));
        assert_eq!(animation_duration_from_resources(&res, 93, 0), Some(150));
        assert_eq!(animation_duration_from_resources(&res, 93, -3), Some(150));
        // Unknown part falls back to (0, 0).
        assert_eq!(animation_duration_from_resources(&res, 42, 1), Some(75));
        assert_eq!(animation_duration_from_resources(&res, -1, -1), Some(75));
    }

    #[test]
    fn packthem_version_strictly_requires_v4_only() {
        let cmap = build_cmap(&["Animations"], true);
        let payload = build_payload(&[(2, 0, 180)], true);
        let amap = build_amap(
            &[AmapRec {
                symbol: SYMBOL_ANIMATION,
                ty: TYPE_ANIMATION_DATA,
                class_idx: 0,
                part: 93,
                state: 1,
                res_id: 0,
                reserved: 0,
                payload: &payload,
            }],
            true,
        );

        // Version 4 succeeds.
        let v4 = make_v4_resources(
            Some(&4u16.to_le_bytes()),
            Some(cmap.clone()),
            Some(amap.clone()),
        );
        assert_eq!(animation_duration_from_resources(&v4, 93, 1), Some(180));
        // Unknown part without (0, 0) fallback returns None.
        assert_eq!(animation_duration_from_resources(&v4, 94, 1), None);

        // Version 3 (legacy XP/Wine), 999 (retail ReviseVersionIfNecessary -> E_UNEXPECTED),
        // 5, wrong lengths, and missing PACKTHEM_VERSION are all rejected.
        let v3 = 3u16.to_le_bytes();
        let v999 = 999u16.to_le_bytes();
        let v5 = 5u16.to_le_bytes();
        for bad in [
            Some(&v3[..]),
            Some(&v999[..]),
            Some(&v5[..]),
            Some(&[4u8][..]),
            Some(&[4u8, 0, 0, 0][..]),
            None,
        ] {
            let res = make_v4_resources(bad, Some(cmap.clone()), Some(amap.clone()));
            assert_eq!(animation_duration_from_resources(&res, 93, 1), None);
        }
    }

    #[test]
    fn rejects_malformed_truncated_and_overflowing_cmap_amap_and_payloads() {
        // Malformed CMAP cases.
        assert_eq!(parse_cmap_animations_class(&[]), None);
        assert_eq!(
            parse_cmap_animations_class(&utf16_bytes("Animations")),
            None
        ); // no NUL
        assert_eq!(parse_cmap_animations_class(&[0, 0]), None); // empty class name
        let mut trailing_empty = build_cmap(&["Animations"], true);
        trailing_empty.extend([0, 0]);
        assert_eq!(parse_cmap_animations_class(&trailing_empty), None);
        let mut trailing_odd = build_cmap(&["Animations"], true);
        trailing_odd.push(b'A');
        assert_eq!(parse_cmap_animations_class(&trailing_odd), None);
        assert_eq!(
            parse_cmap_animations_class(&build_cmap(&["Button", "Window"], true)),
            None
        );

        // Malformed AMAP cases.
        assert_eq!(find_animation_payload(&[], 0, 1, 93, 1), None);
        assert_eq!(find_animation_payload(&[0u8; 31], 0, 1, 93, 1), None);

        let good_payload = build_payload(&[(2, 0, 100)], true);
        let mut bad_class = build_amap(
            &[AmapRec {
                symbol: SYMBOL_ANIMATION,
                ty: TYPE_ANIMATION_DATA,
                class_idx: 2, // >= class_count (1)
                part: 93,
                state: 1,
                res_id: 0,
                reserved: 0,
                payload: &good_payload,
            }],
            true,
        );
        assert_eq!(find_animation_payload(&bad_class, 0, 1, 93, 1), None);

        // Negative data_len rejected.
        put_u32(&mut bad_class, 8, 0);
        put_u32(&mut bad_class, 28, (-4i32) as u32);
        assert_eq!(find_animation_payload(&bad_class, 0, 1, 93, 1), None);

        // Huge data_len overflowing slice rejected.
        put_u32(&mut bad_class, 28, i32::MAX as u32);
        assert_eq!(find_animation_payload(&bad_class, 0, 1, 93, 1), None);

        // External resID != 0 on Animations 20000/241 rejected.
        let external_anim = build_amap(
            &[AmapRec {
                symbol: SYMBOL_ANIMATION,
                ty: TYPE_ANIMATION_DATA,
                class_idx: 0,
                part: 93,
                state: 1,
                res_id: 1,
                reserved: 0,
                payload: &[],
            }],
            true,
        );
        assert_eq!(find_animation_payload(&external_anim, 0, 1, 93, 1), None);

        // Malformed payload cases.
        assert_eq!(parse_animation_payload_duration(&[0u8; 11]), None);

        let mut bad_cb_total = good_payload.clone();
        put_u32(&mut bad_cb_total, 0, (good_payload.len() as u32) + 4);
        assert_eq!(parse_animation_payload_duration(&bad_cb_total), None);

        let mut bad_off_prop = good_payload.clone();
        put_u32(&mut bad_off_prop, 4, 8); // overlaps 12-byte header
        assert_eq!(parse_animation_payload_duration(&bad_off_prop), None);

        let mut bad_off_prop_end = good_payload.clone();
        put_u32(&mut bad_off_prop_end, 4, (good_payload.len() as u32) - 4);
        assert_eq!(parse_animation_payload_duration(&bad_off_prop_end), None);

        let mut bad_count = good_payload.clone();
        put_u32(&mut bad_count, 16, u32::MAX);
        assert_eq!(parse_animation_payload_duration(&bad_count), None);

        let mut bad_transform_type = good_payload.clone();
        put_u32(&mut bad_transform_type, 48, 999);
        assert_eq!(parse_animation_payload_duration(&bad_transform_type), None);

        // Truncated by 1 byte below TATT_OPACITY actual size (28).
        let unpadded_opacity = build_payload(&[(2, 10, 50)], false);
        let mut trunc = unpadded_opacity[..unpadded_opacity.len() - 1].to_vec();
        let truncated_size = trunc.len() as u32;
        put_u32(&mut trunc, 0, truncated_size);
        assert_eq!(parse_animation_payload_duration(&trunc), None);
    }

    #[test]
    fn animation_duration_reads_active_theme_manager_guest_vfs_pe_and_preserves_last_error() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _mount = crate::path::tests::temp_mount(r"C:\Anim562");
        unsafe {
            let _tm_guard = ThemeManagerGuard::save();

            let cmap = build_cmap(&["Globals", "Animations"], true);
            let payload = build_payload(&[(0, 40, 160), (2, 100, 150)], true); // max = 250
            let amap = build_amap(
                &[AmapRec {
                    symbol: SYMBOL_ANIMATION,
                    ty: TYPE_ANIMATION_DATA,
                    class_idx: 1,
                    part: 93,
                    state: 1,
                    res_id: 0,
                    reserved: 0,
                    payload: &payload,
                }],
                true,
            );
            let v4_pe = build_pe_image(vec![
                (Text("AMAP"), vec![(Text("AMAP"), amap.clone())]),
                (Text("CMAP"), vec![(Text("CMAP"), cmap.clone())]),
                (
                    Text("PACKTHEM_VERSION"),
                    vec![(Id(1), PACKTHEM_VERSION_V4.to_vec())],
                ),
            ]);
            let v3_pe = build_pe_image(vec![
                (Text("AMAP"), vec![(Text("AMAP"), amap)]),
                (Text("CMAP"), vec![(Text("CMAP"), cmap)]),
                (
                    Text("PACKTHEM_VERSION"),
                    vec![(Id(1), 3u16.to_le_bytes().to_vec())],
                ),
            ]);

            let v4_path = r"C:\Anim562\aero_v4.msstyles";
            let v3_path = r"C:\Anim562\legacy_v3.msstyles";
            write_guest_file(v4_path, &v4_pe);
            write_guest_file(v3_path, &v3_pe);

            let sentinel = 0x0562_0093u32;

            // Inactive ThemeManager returns None even when DllName points to valid v4 PE.
            write_tm_values(&[
                ("ThemeActive", Some("0")),
                ("DllName", Some(v4_path)),
                ("ColorName", Some("NormalColor")),
                ("SizeName", Some("NormalSize")),
            ]);
            crate::teb::set_last_error(sentinel);
            assert_eq!(animation_duration(93, 1), None);
            assert_eq!(crate::teb::last_error(), sentinel);

            // Active ThemeManager pointing to nonexistent guest file returns None and preserves last error.
            write_tm_values(&[
                ("ThemeActive", Some("1")),
                ("DllName", Some(r"C:\Anim562\missing.msstyles")),
            ]);
            crate::teb::set_last_error(sentinel);
            assert_eq!(animation_duration(93, 1), None);
            assert_eq!(crate::teb::last_error(), sentinel);

            // Active ThemeManager pointing to v3 PE is rejected by v4 AMAP parser.
            write_tm_values(&[("ThemeActive", Some("1")), ("DllName", Some(v3_path))]);
            crate::teb::set_last_error(sentinel);
            assert_eq!(animation_duration(93, 1), None);
            assert_eq!(crate::teb::last_error(), sentinel);

            // Active ThemeManager pointing to valid v4 PE returns parsed duration.
            write_tm_values(&[("ThemeActive", Some("1")), ("DllName", Some(v4_path))]);
            crate::teb::set_last_error(sentinel);
            assert_eq!(animation_duration(93, 1), Some(250));
            assert_eq!(animation_duration(93, 2), None);
            assert_eq!(crate::teb::last_error(), sentinel);

            file::DeleteFileW(to_wide_z(v4_path).as_ptr());
            file::DeleteFileW(to_wide_z(v3_path).as_ptr());
        }
    }
}
