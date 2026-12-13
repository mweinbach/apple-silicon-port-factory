// GDI color context lookup, output lengths and callback conventions follow
// Wine 12.0-rc2 dlls/gdi32/icm.c, include/wingdi.h. Copyright 2004 Marcus
// Meissner, 2008 Hans Leidekker. SPDX-License-Identifier: LGPL-2.1-or-later
// LOGCOLORSPACE lifetime and calibrated RGB conversion use the runtime's
// own mscms engine. No profile is installed on the host.
use super::*;
use crate::kernel32::string::{decode_cp_to_utf16_strict, encode_utf16_to_cp, resolve_cp};
use crate::misc::mscms::{self, GdiMapper as Mapper};
use std::ptr::null;

const LCS_SIGNATURE: u32 = u32::from_be_bytes(*b"PSOC");
const LCS_VERSION: u32 = 0x400;
const ERROR_INVALID_PROFILE: u32 = 2011;
const LOG_A: usize = 328;
const LOG_W: usize = 588;
const ICM_OFF: i32 = 1;
const ICM_ON: i32 = 2;
const ICM_QUERY: i32 = 3;

// A private stock handle, never returned by GetStockObject(index).
pub(super) const DEFAULT_COLORSPACE: u32 = 21;
pub(super) const OBJ_COLORSPACE: u32 = 14;

#[derive(Debug)]
pub(super) struct ColorSpace {
    // signature, version, size, type, intent, CIEXYZTRIPLE, R/G/B gamma.
    header: [u32; 17],
    name: Vec<u16>,
}

impl ColorSpace {
    fn default_rgb() -> &'static Self {
        static SPACE: OnceLock<ColorSpace> = OnceLock::new();
        SPACE.get_or_init(|| {
            let mut header = [0; 17];
            header[..5].copy_from_slice(&[
                LCS_SIGNATURE,
                LCS_VERSION,
                LOG_W as u32,
                mscms::LCS_sRGB,
                4,
            ]);
            ColorSpace {
                header,
                name: Vec::new(),
            }
        })
    }

    fn valid(&self) -> bool {
        if self.header[0] != LCS_SIGNATURE
            || self.header[1] != LCS_VERSION
            || !matches!(self.header[4], 1 | 2 | 4 | 8)
        {
            return false;
        }
        match self.header[3] {
            mscms::LCS_sRGB | mscms::LCS_WINDOWS_COLOR_SPACE => true,
            mscms::LCS_CALIBRATED_RGB => {
                // A calibrated space must describe a real invertible matrix.
                // Reject unsupported profile-linked or degenerate inputs
                // instead of allowing a generic RGB fallback in the engine.
                let v: [f64; 9] =
                    std::array::from_fn(|i| self.header[5 + i] as i32 as f64 / 1073741824.0);
                let determinant = v[0] * (v[4] * v[8] - v[5] * v[7])
                    - v[1] * (v[3] * v[8] - v[5] * v[6])
                    + v[2] * (v[3] * v[7] - v[4] * v[6]);
                self.name.is_empty()
                    && determinant.abs() > 1e-10
                    && self.header[14..].iter().all(|&g| g > 0)
            }
            _ => false,
        }
    }
}

fn space(objects: &HashMap<usize, Obj>, handle: usize) -> Option<&ColorSpace> {
    if handle == stock_handle(DEFAULT_COLORSPACE) {
        return Some(ColorSpace::default_rgb());
    }
    let Obj::ColorSpace(space) = objects.get(&handle)? else {
        return None;
    };
    Some(space)
}

unsafe fn create_space(input: *const u8, wide: bool) -> usize {
    let size = if wide { LOG_W } else { LOG_A };
    if !guest_buffer(input, size, false) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut header = input.cast::<[u32; 17]>().read_unaligned();
    if header[2] as usize != size {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    header[2] = LOG_W as u32;
    let raw = input.add(68);
    let name = if wide {
        let units = raw.cast::<[u16; 260]>().read_unaligned();
        let Some(len) = units.iter().position(|&u| u == 0) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        units[..len].to_vec()
    } else {
        let bytes = raw.cast::<[u8; 260]>().read_unaligned();
        let Some(len) = bytes.iter().position(|&c| c == 0) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let Ok(units) = decode_cp_to_utf16_strict(resolve_cp(0), &bytes[..len], false) else {
            return 0;
        };
        units
    };
    let space = ColorSpace { header, name };
    if !space.valid() {
        log::debug!(
            "CreateColorSpace: invalid or unsupported LOGCOLORSPACE type {:#x}",
            header[3]
        );
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let handle = NEXT.fetch_add(4, Ordering::Relaxed);
    objs()
        .lock()
        .unwrap()
        .insert(handle, Obj::ColorSpace(Arc::new(space)));
    handle
}

pub unsafe extern "win64" fn CreateColorSpaceA(input: *const u8) -> usize {
    create_space(input, false)
}
pub unsafe extern "win64" fn CreateColorSpaceW(input: *const u8) -> usize {
    create_space(input, true)
}

unsafe fn get_log(handle: usize, output: *mut u8, capacity: u32, wide: bool) -> BOOL {
    let size = if wide { LOG_W } else { LOG_A };
    if (capacity as usize) < size {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !guest_buffer(output, size, true) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let m = objs().lock().unwrap();
    let Some(cs) = space(&m, handle) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut header = cs.header;
    header[2] = size as u32;
    let mut bytes = [0u8; LOG_W];
    bytes
        .as_mut_ptr()
        .cast::<[u32; 17]>()
        .write_unaligned(header);
    if wide {
        for (i, &unit) in cs.name.iter().enumerate() {
            bytes
                .as_mut_ptr()
                .add(68 + 2 * i)
                .cast::<u16>()
                .write_unaligned(unit);
        }
    } else {
        let Ok((ansi, _)) = encode_utf16_to_cp(resolve_cp(0), &cs.name, None) else {
            return FALSE;
        };
        if ansi.len() >= 260 {
            return FALSE;
        }
        bytes[68..68 + ansi.len()].copy_from_slice(&ansi);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, size);
    TRUE
}

pub unsafe extern "win64" fn GetLogColorSpaceW(handle: usize, output: *mut u8, size: u32) -> BOOL {
    get_log(handle, output, size, true)
}
pub unsafe extern "win64" fn GetLogColorSpaceA(handle: usize, output: *mut u8, size: u32) -> BOOL {
    get_log(handle, output, size, false)
}

pub unsafe extern "win64" fn DeleteColorSpace(handle: usize) -> BOOL {
    let mut m = objs().lock().unwrap();
    if !matches!(m.get(&handle), Some(Obj::ColorSpace(_))) {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if m.values().any(|obj| {
        let Obj::Dc(dc) = obj else {
            return false;
        };
        dc.icm.space == handle || dc.saved.iter().any(|s| s.icm.space == handle)
    }) {
        return FALSE;
    }
    // A preview can retain the old color transform while a new input
    // space is selected. Deleting that old space releases its proof.
    for obj in m.values_mut() {
        let Obj::Dc(dc) = obj else {
            continue;
        };
        for level in std::iter::once(&mut dc.state).chain(&mut dc.saved) {
            if level.icm.proof.as_ref().is_some_and(|p| p.space == handle) {
                level.icm.proof = None;
            }
        }
    }
    m.remove(&handle);
    TRUE
}

pub unsafe extern "win64" fn GetColorSpace(hdc: usize) -> usize {
    dc_attr(hdc, 0, |dc| dc.icm.space)
}

#[derive(Debug)]
struct Profile {
    path: String,
    data: Vec<u8>,
}

impl Profile {
    fn open(path: String) -> Option<Arc<Self>> {
        let Some((data, _)) = mscms::load_profile_bytes_from_path(&path) else {
            crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
            return None;
        };
        if !mscms::is_valid_icc_profile(&data)
            || data.len() > 64 * 1024 * 1024
            || data.get(16..20) != Some(&b"RGB "[..])
            || data.get(20..24) != Some(&b"XYZ "[..])
        {
            crate::teb::set_last_error(ERROR_INVALID_PROFILE);
            return None;
        }
        Some(Arc::new(Self { path, data }))
    }

    fn standard() -> Option<Arc<Self>> {
        let mut path = [0u16; 260];
        let mut bytes = std::mem::size_of_val(&path) as u32;
        if unsafe {
            mscms::GetStandardColorSpaceProfileW(
                null(),
                mscms::LCS_sRGB,
                path.as_mut_ptr(),
                &mut bytes,
            )
        } == FALSE
        {
            return None;
        }
        let len = path.iter().position(|&u| u == 0)?;
        Self::open(String::from_utf16(&path[..len]).ok()?)
    }
}

#[derive(Clone, Debug)]
pub(super) struct State {
    pub(super) space: usize,
    profile: Option<Arc<Profile>>,
    mapper: Option<Arc<Mapper>>,
    proof: Option<Proof>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            space: stock_handle(DEFAULT_COLORSPACE),
            profile: None,
            mapper: None,
            proof: None,
        }
    }
}

fn profile_for(hdc: usize) -> Option<Arc<Profile>> {
    // Resolve the default outside the GDI lock, including the VFS lookup.
    let profile = dc_attr(hdc, None, |dc| Some(dc.icm.profile.clone()))?;
    profile.or_else(Profile::standard)
}

unsafe fn get_profile(hdc: usize, size: *mut u32, output: *mut u8, wide: bool) -> BOOL {
    if !guest_buffer(size, 1, true) {
        return FALSE;
    }
    let Some(profile) = profile_for(hdc) else {
        return FALSE;
    };
    let units: Vec<_> = profile.path.encode_utf16().chain([0]).collect();
    let bytes = if wide {
        units
            .iter()
            .flat_map(|c| c.to_le_bytes())
            .collect::<Vec<_>>()
    } else {
        let Ok((ansi, _)) = encode_utf16_to_cp(resolve_cp(0), &units, None) else {
            return FALSE;
        };
        ansi
    };
    let capacity = size.read_unaligned() as usize;
    let needed = if wide { units.len() } else { bytes.len() };
    size.write_unaligned(needed as u32);
    if capacity < needed || output.is_null() {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !guest_buffer(output, bytes.len(), true) {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn GetICMProfileA(hdc: usize, size: *mut u32, name: *mut u8) -> BOOL {
    get_profile(hdc, size, name, false)
}
pub unsafe extern "win64" fn GetICMProfileW(hdc: usize, size: *mut u32, name: *mut u16) -> BOOL {
    get_profile(hdc, size, name.cast(), true)
}

unsafe fn enumerate(hdc: usize, callback: usize, param: isize, wide: bool) -> i32 {
    if callback == 0 {
        return -1;
    }
    let Some(profile) = profile_for(hdc) else {
        return -1;
    };
    let mut units: Vec<_> = profile.path.encode_utf16().chain([0]).collect();
    if wide {
        crate::call_guest8(
            callback,
            units.as_mut_ptr() as u64,
            param as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    } else {
        let Ok((mut bytes, _)) = encode_utf16_to_cp(resolve_cp(0), &units, None) else {
            return -1;
        };
        crate::call_guest8(
            callback,
            bytes.as_mut_ptr() as u64,
            param as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }
}

pub unsafe extern "win64" fn EnumICMProfilesA(hdc: usize, callback: usize, param: isize) -> i32 {
    enumerate(hdc, callback, param, false)
}
pub unsafe extern "win64" fn EnumICMProfilesW(hdc: usize, callback: usize, param: isize) -> i32 {
    enumerate(hdc, callback, param, true)
}

// The color engine owns the matrix/TRC objects. Copying a saved DC copies
// handles to an immutable transform, avoiding global transform lookups in
// inner pixel loops.
fn mapper(cs: &ColorSpace, profile: &Profile) -> Option<Arc<Mapper>> {
    let Some(transform) = Mapper::new(&cs.header, &profile.data) else {
        log::debug!(
            "GDI ICM: requires a matrix/TRC RGB output profile and calibrated or sRGB input"
        );
        crate::teb::set_last_error(ERROR_INVALID_PROFILE);
        return None;
    };
    Some(Arc::new(transform))
}

impl DcState {
    pub(super) fn icm_enabled(&self) -> bool {
        self.icm.mapper.is_some()
    }

    #[inline]
    pub(super) fn icm_color(&self, color: u32) -> u32 {
        let Some(map) = &self.icm.mapper else {
            return color;
        };
        if let Some(proof) = self.icm.active_proof() {
            return proof.preview.translate(proof.device.translate(color));
        }
        map.translate(color)
    }
    #[inline]
    pub(super) fn icm_pixel(&self, pixel: [u8; 4]) -> [u8; 4] {
        if self.icm.mapper.is_none() {
            return pixel;
        }
        let mut translated = colorref_to_rgba(self.icm_color(rgba_to_colorref(pixel)));
        translated[3] = pixel[3];
        translated
    }
}

pub unsafe extern "win64" fn SetColorSpace(hdc: usize, handle: usize) -> usize {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    let Some(cs) = space(&m, handle) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    let next = if dc.icm.mapper.is_some() {
        let Some(profile) = dc.icm.profile.as_ref() else {
            return 0;
        };
        let Some(transform) = mapper(cs, profile) else {
            return 0;
        };
        Some(transform)
    } else {
        None
    };
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return 0;
    };
    dc.icm.mapper = next;
    std::mem::replace(&mut dc.icm.space, handle)
}

unsafe fn set_profile(hdc: usize, name: *const u8, wide: bool) -> BOOL {
    if name.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !dc_attr(hdc, false, |_| true) {
        return FALSE;
    }
    let Some(path) = dc_ext::context_name(name, wide)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() < 260)
    else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(profile) = Profile::open(path) else {
        return FALSE;
    };
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return FALSE;
    };
    let Some(cs) = space(&m, dc.icm.space) else {
        return FALSE;
    };
    let Some(transform) = mapper(cs, &profile) else {
        return FALSE;
    };
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    if dc.icm.mapper.is_some() {
        dc.icm.mapper = Some(transform);
    }
    dc.icm.profile = Some(profile);
    TRUE
}

pub unsafe extern "win64" fn SetICMProfileA(hdc: usize, name: *const u8) -> BOOL {
    set_profile(hdc, name, false)
}
pub unsafe extern "win64" fn SetICMProfileW(hdc: usize, name: *const u16) -> BOOL {
    set_profile(hdc, name.cast(), true)
}

pub unsafe extern "win64" fn SetICMMode(hdc: usize, mode: i32) -> i32 {
    match mode {
        ICM_QUERY => dc_attr(hdc, 0, |dc| {
            if dc.icm.mapper.is_some() {
                ICM_ON
            } else {
                ICM_OFF
            }
        }),
        ICM_OFF => change_dc_attr(hdc, 0, |dc| {
            dc.icm.proof = None;
            dc.icm.mapper = None;
            ICM_OFF
        }),
        ICM_ON => {
            let Some(fallback) = profile_for(hdc) else {
                return 0;
            };
            let mut m = objs().lock().unwrap();
            let Some(Obj::Dc(dc)) = m.get(&hdc) else {
                return 0;
            };
            let Some(cs) = space(&m, dc.icm.space) else {
                return 0;
            };
            let profile = dc.icm.profile.clone().unwrap_or(fallback);
            let Some(transform) = mapper(cs, &profile) else {
                return 0;
            };
            let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
                return 0;
            };
            dc.icm.profile = Some(profile);
            dc.icm.mapper = Some(transform);
            ICM_ON
        }
        _ => {
            log::debug!("SetICMMode: unsupported mode {mode}");
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

pub(super) fn selected_mapper(hdc: usize) -> Option<Arc<Mapper>> {
    let profile = profile_for(hdc)?;
    let m = objs().lock().unwrap();
    let Obj::Dc(dc) = m.get(&hdc)? else {
        return None;
    };
    if let Some(proof) = dc.icm.active_proof() {
        return Some(Arc::clone(&proof.device));
    }
    if let Some(mapper) = &dc.icm.mapper {
        return Some(Arc::clone(mapper));
    }
    mapper(
        space(&m, dc.icm.space)?,
        dc.icm.profile.as_ref().unwrap_or(&profile),
    )
}

// RGBTRIPLE is packed B,G,R. Stage all results before writing the output
// since the caller may place it inside the input buffer.
pub unsafe extern "win64" fn CheckColorsInGamut(
    hdc: usize,
    triples: *const u8,
    result: *mut u8,
    count: u32,
) -> BOOL {
    let n = count as usize;
    if n == 0
        || n > 1 << 24
        || !guest_buffer(triples, n * 3, false)
        || !guest_buffer(result, n, true)
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(mapping) = selected_mapper(hdc) else {
        return FALSE;
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(n).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    for i in 0..n {
        let [b, g, r] = triples.add(i * 3).cast::<[u8; 3]>().read_unaligned();
        let color = u32::from_le_bytes([r, g, b, 0]);
        out.push(if mapping.in_gamut(color) { 0u8 } else { 255 });
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), result, n);
    TRUE
}

#[derive(Clone, Debug)]
struct Proof {
    target: usize,
    space: usize,
    target_lifetime: std::sync::Weak<()>,
    device: Arc<Mapper>,
    preview: Arc<Mapper>,
    active: bool,
}

impl State {
    pub(super) fn for_compatible_dc(&self) -> Self {
        Self {
            proof: None,
            ..self.clone()
        }
    }

    fn active_proof(&self) -> Option<&Proof> {
        self.proof
            .as_ref()
            .filter(|p| p.active && p.target_lifetime.strong_count() > 0)
    }
}

/// The proof first clips to the target's gamut, then sends the encoded
/// values through the preview device. Changes to the selected logical
/// space take effect only after disabling the snapshot.
pub unsafe extern "win64" fn ColorMatchToTarget(hdc: usize, target: usize, action: u32) -> BOOL {
    const CS_ENABLE: u32 = 1;
    const CS_DISABLE: u32 = 2;
    const CS_DELETE_TRANSFORM: u32 = 3;
    if hdc == target || !matches!(action, CS_ENABLE | CS_DISABLE | CS_DELETE_TRANSFORM) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut m = objs().lock().unwrap();
    let (Some(Obj::Dc(dc)), Some(Obj::Dc(dst))) = (m.get(&hdc), m.get(&target)) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if dc.icm.mapper.is_none() || dst.icm.mapper.is_none() {
        return FALSE;
    }

    let proof = if action == CS_ENABLE {
        // The API disallows cascaded proofing in either direction.
        if dst.icm.active_proof().is_some()
            || dc.icm.active_proof().is_some_and(|p| p.target != target)
            || m.values().any(|entry| {
                matches!(entry, Obj::Dc(other) if other.icm.active_proof().is_some_and(|p| p.target == hdc))
            })
        {
            return FALSE;
        }
        if dc.icm.active_proof().is_some() {
            return TRUE;
        }
        let (Some(source), Some(destination), Some(cs)) = (
            dc.icm.profile.as_ref(),
            dst.icm.profile.as_ref(),
            space(&m, dc.icm.space),
        ) else {
            return FALSE;
        };
        let Some(device) = mapper(cs, destination) else {
            return FALSE;
        };
        let Some(preview) = Mapper::between(&destination.data, &source.data) else {
            crate::teb::set_last_error(ERROR_INVALID_PROFILE);
            return FALSE;
        };
        Some(Proof {
            target,
            space: dc.icm.space,
            target_lifetime: Arc::downgrade(&dst.lifetime),
            device,
            preview: Arc::new(preview),
            active: true,
        })
    } else {
        let Some(previous) = dc.icm.proof.as_ref().filter(|p| p.target == target) else {
            return FALSE;
        };
        (action == CS_DISABLE).then(|| Proof {
            active: false,
            ..previous.clone()
        })
    };
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return FALSE;
    };
    dc.icm.proof = proof;
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    /// D50 sRGB primaries, red and blue swapped, linear input.
    fn swapped_space() -> [u32; LOG_W / 4] {
        let mut data = [0u32; LOG_W / 4];
        data[..5].copy_from_slice(&[LCS_SIGNATURE, LCS_VERSION, LOG_W as u32, 0, 4]);
        for (slot, value) in data[5..14].iter_mut().zip([
            0.14306641, 0.06060791, 0.71409607, 0.38514709, 0.71687317, 0.09707642, 0.43606567,
            0.22248840, 0.01391602,
        ]) {
            *slot = (value * 1073741824.0f64).round() as u32;
        }
        data[14..17].fill(1 << 16);
        data
    }

    #[test]
    fn profile_sizes_are_character_counts_and_failures_preserve_selection() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut odd = [0xccu8; 6];
            let n = odd.as_mut_ptr().add(1).cast::<u32>();
            n.write_unaligned(0);
            assert_eq!(GetICMProfileW(dc, n, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let needed = n.read_unaligned() as usize;
            assert!((2..=260).contains(&needed));
            let mut output = vec![0xccu8; 2 + 2 * needed];
            let name = output.as_mut_ptr().add(1).cast::<u16>();
            n.write_unaligned(needed as u32 - 1);
            assert_eq!(GetICMProfileW(dc, n, name), FALSE);
            assert_eq!(n.read_unaligned(), needed as u32);
            assert!(output.iter().all(|&b| b == 0xcc));
            assert_eq!(GetICMProfileW(dc, n, name), TRUE);
            assert_eq!(name.add(needed - 1).read_unaligned(), 0);
            assert_eq!(
                [odd[0], odd[5], output[0], output[2 * needed + 1]],
                [0xcc; 4]
            );
            assert_eq!(SetICMProfileW(dc, name), TRUE);
            let mut path = [0u8; 520];
            n.write_unaligned(path.len() as u32);
            assert_eq!(GetICMProfileA(dc, n, path.as_mut_ptr()), TRUE);
            assert_eq!(path[n.read_unaligned() as usize - 1], 0);
            assert_eq!(SetICMProfileA(dc, path.as_ptr()), TRUE);
            assert_eq!(SetICMProfileA(0, path.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(SetICMProfileA(dc, null()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetICMProfileA(dc, b"gdi-no-profile-20b2.icm\0".as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            let snapshot = output.clone();
            n.write_unaligned(needed as u32);
            assert_eq!(GetICMProfileW(dc, n, name), TRUE);
            assert_eq!(output, snapshot);
            assert_eq!(EnumICMProfilesA(dc, 0, 0), -1);
            assert_eq!(EnumICMProfilesW(dc, 0, 0), -1);
            assert_eq!(SetICMMode(dc, -1), 0);
            assert_eq!(SetICMMode(dc, ICM_QUERY), ICM_OFF);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(SetICMMode(dc, ICM_QUERY), 0);
        }
    }

    #[test]
    fn logcolorspace_converts_layout_and_keeps_saved_levels_live() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let stock = GetColorSpace(dc);
            assert_ne!(stock, 0);
            assert_eq!(GetObjectType(stock), OBJ_COLORSPACE);
            let mut input = [0xccu8; LOG_A + 2];
            let ptr = input.as_mut_ptr().add(1);
            assert_eq!(GetLogColorSpaceA(stock, ptr, LOG_A as u32 - 1), FALSE);
            assert!(input.iter().all(|&b| b == 0xcc));
            assert_eq!(GetLogColorSpaceA(stock, ptr, LOG_A as u32), TRUE);
            assert_eq!([input[0], input[LOG_A + 1]], [0xcc; 2]);
            assert_eq!(ptr.cast::<u32>().read_unaligned(), LCS_SIGNATURE);
            assert_eq!(ptr.add(8).cast::<u32>().read_unaligned(), LOG_A as u32);
            ptr.add(68).write(b'X');
            let handle = CreateColorSpaceA(ptr);
            assert_ne!(handle, 0);
            let mut out = [0u8; LOG_W + 1];
            let wide = out.as_mut_ptr().add(1);
            assert_eq!(GetLogColorSpaceW(handle, wide, LOG_W as u32), TRUE);
            assert_eq!(wide.add(8).cast::<u32>().read_unaligned(), LOG_W as u32);
            assert_eq!(wide.add(68).cast::<u16>().read_unaligned(), b'X' as u16);
            assert_eq!(GetObjectType(handle), OBJ_COLORSPACE);
            assert_eq!(SetColorSpace(dc, handle), stock);
            assert_eq!(GetCurrentObject(dc, OBJ_COLORSPACE), handle);
            assert_eq!(DeleteColorSpace(handle), FALSE);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SelectObject(dc, stock), handle);
            assert_eq!(DeleteObject(handle), FALSE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetColorSpace(dc), handle);
            assert_eq!(SetColorSpace(dc, stock), handle);
            assert_eq!(DeleteColorSpace(handle), TRUE);
            assert_eq!(SetColorSpace(dc, handle), 0);
            assert_eq!(GetColorSpace(dc), stock);
            assert_eq!(DeleteColorSpace(stock), FALSE);
            ptr.write(0);
            assert_eq!(CreateColorSpaceA(ptr), 0);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn palette_correction_preserves_flags_explicit_indices_and_unselected_entries() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let cs = CreateColorSpaceW(swapped_space().as_ptr().cast());
            let old = SetColorSpace(dc, cs);
            assert_ne!(old, 0);
            let values = [0x0003_0300u32, 0x0000_00ff, 0x0100_00ff, 0x0200_0007];
            let pal = CreatePalette(values.as_ptr().cast());
            let mut result = [0u32; 3];
            assert_eq!(ColorCorrectPalette(dc, pal, 1, 3), FALSE);
            assert_eq!(ColorCorrectPalette(dc, pal, u32::MAX, 2), FALSE);
            assert_eq!(GetPaletteEntries(pal, 0, 3, result.as_mut_ptr().cast()), 3);
            assert_eq!(&result, &values[1..]);
            assert_eq!(ColorCorrectPalette(dc, pal, 1, 2), TRUE);
            assert_eq!(GetPaletteEntries(pal, 0, 3, result.as_mut_ptr().cast()), 3);
            assert_eq!(result, [0x0000_00ff, 0x01ff_0000, 0x0200_0007]);
            assert_eq!(SetColorSpace(dc, old), cs);
            assert_eq!(DeleteColorSpace(cs), TRUE);
            assert_eq!(DeleteObject(pal), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn enabled_icm_maps_pen_brush_and_pixels_and_restore_reverts_it() {
        unsafe {
            let cs = CreateColorSpaceW(swapped_space().as_ptr().cast());
            assert_ne!(cs, 0);
            let dc = CreateCompatibleDC(0);
            let bmp = CreateCompatibleBitmap(dc, 5, 3);
            let old = SelectObject(dc, bmp);
            let brush = CreateSolidBrush(0xff);
            let prior = SelectObject(dc, brush);
            assert_eq!(SaveDC(dc), 1);
            assert_ne!(SetColorSpace(dc, cs), 0);
            assert_eq!(SetPixel(dc, 0, 0, 0xff), 0xff);
            assert_eq!(SetICMMode(dc, ICM_ON), ICM_ON);
            assert_eq!(SetICMMode(dc, ICM_QUERY), ICM_ON);
            assert_eq!(SetPixel(dc, 1, 0, 0xff), 0xff0000);
            assert_eq!(GetNearestColor(dc, 0xff), 0xff0000);
            assert_eq!(PatBlt(dc, 2, 0, 1, 1, 0x00f00021), TRUE);
            assert_eq!(GetPixel(dc, 2, 0), 0xff0000);
            let pen = CreatePen(0, 1, 0xff0000);
            let prior_pen = SelectObject(dc, pen);
            assert_eq!(MoveToEx(dc, 1, 1, null_mut()), TRUE);
            assert_eq!(LineTo(dc, 3, 1), TRUE);
            assert_eq!(GetPixel(dc, 2, 1), 0xff);
            assert_eq!(SelectObject(dc, prior_pen), pen);
            assert_eq!(DeleteObject(pen), TRUE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(SetICMMode(dc, ICM_QUERY), ICM_OFF);
            assert_eq!(SetPixel(dc, 3, 0, 0xff), 0xff);
            assert_eq!(DeleteColorSpace(cs), TRUE);
            SelectObject(dc, prior);
            SelectObject(dc, old);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteObject(bmp), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn icm_opaque_empty_text_uses_device_background() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bmp = CreateCompatibleBitmap(dc, 4, 3);
            let old = SelectObject(dc, bmp);
            let cs = CreateColorSpaceW(swapped_space().as_ptr().cast());
            let stock = SetColorSpace(dc, cs);
            assert_ne!(stock, 0);
            assert_eq!(SetICMMode(dc, ICM_ON), ICM_ON);
            SetBkColor(dc, 0xff);
            let rect = GdiRect {
                left: 1,
                top: 1,
                right: 3,
                bottom: 2,
            };
            assert_eq!(ExtTextOutW(dc, 0, 0, 2, &rect, null(), 0, null()), TRUE);
            assert_eq!(GetPixel(dc, 1, 1), 0xff0000);
            assert_eq!(GetPixel(dc, 3, 1), 0);
            assert_eq!(GetBkColor(dc), 0xff);
            SelectObject(dc, old);
            SetColorSpace(dc, stock);
            assert_eq!(DeleteColorSpace(cs), TRUE);
            assert_eq!(DeleteObject(bmp), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn compatible_dc_copies_color_state_without_extending_a_proof_target() {
        unsafe {
            let preview = CreateCompatibleDC(0);
            let target = CreateCompatibleDC(0);
            let cs = CreateColorSpaceW(swapped_space().as_ptr().cast());
            let stock = SetColorSpace(target, cs);
            assert_ne!(stock, 0);
            assert_eq!(SetICMMode(target, ICM_ON), ICM_ON);
            let copy = CreateCompatibleDC(target);
            let a = CreateBitmap(1, 1, 1, 32, null());
            let b = CreateBitmap(1, 1, 1, 32, null());
            assert_ne!(SelectObject(preview, a), 0);
            assert_ne!(SelectObject(copy, b), 0);
            assert_eq!(SetICMMode(copy, ICM_QUERY), ICM_ON);
            assert_eq!(GetColorSpace(copy), cs);
            assert_eq!(SetICMMode(target, ICM_OFF), ICM_OFF);
            assert_eq!(SetColorSpace(target, stock), cs);
            assert_eq!(SetICMMode(copy, ICM_QUERY), ICM_ON);
            assert_eq!(GetNearestColor(copy, 0xff), 0xff0000);
            assert_eq!(DeleteColorSpace(cs), FALSE);

            assert_eq!(SetICMMode(target, ICM_ON), ICM_ON);
            assert_eq!(SetICMMode(preview, ICM_ON), ICM_ON);
            assert_eq!(ColorMatchToTarget(preview, target, 1), TRUE);
            assert_eq!(SetColorSpace(preview, cs), stock);
            assert_eq!(GetNearestColor(preview, 0xff), 0xff);
            assert_eq!(DeleteDC(target), TRUE);
            // The compatible DC still holds the same ICC profile. Only the
            // original proof target's lifetime controls whether it is active.
            assert_eq!(GetNearestColor(preview, 0xff), 0xff0000);
            assert_eq!(DeleteDC(preview), TRUE);
            assert_eq!(DeleteDC(copy), TRUE);
            assert_eq!(DeleteObject(a), TRUE);
            assert_eq!(DeleteObject(b), TRUE);
            assert_eq!(DeleteColorSpace(cs), TRUE);
        }
    }

    #[test]
    fn color_management_translates_dib_input_and_preserves_device_pixels() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let src = CreateCompatibleDC(0);
            let cs = CreateColorSpaceW(swapped_space().as_ptr().cast());
            let stock = SetColorSpace(dc, cs);
            assert_ne!(stock, 0);
            assert_eq!(SetICMMode(dc, ICM_ON), ICM_ON);
            let info = [40u32, 1, 1, 0x0020_0001, 0, 4, 0, 0, 0, 0];
            let header = info.as_ptr().cast();
            let red = [0u8, 0, 255, 127];
            let bits = red.as_ptr();
            let mut dst_pixels = null_mut();
            let mut src_pixels = null_mut();
            let single = CreateDIBSection(src, header, 0, &mut src_pixels, null_mut(), 0);
            assert_ne!(single, 0);
            let mut wide = info;
            wide[1] = 5;
            wide[5] = 20;
            let canvas =
                CreateDIBSection(dc, wide.as_ptr().cast(), 0, &mut dst_pixels, null_mut(), 0);
            assert_ne!(canvas, 0);
            assert_eq!(SetDIBits(dc, canvas, 0, 1, bits, header, 0), 1);
            assert_eq!(
                dst_pixels.cast::<[u8; 4]>().read_unaligned(),
                [255, 0, 0, 127]
            );
            assert_eq!(SetDIBits(src, single, 0, 1, bits, header, 0), 1);
            assert_eq!(src_pixels.cast::<[u8; 4]>().read_unaligned(), red);
            let old = SelectObject(dc, canvas);
            let prior = SelectObject(src, single);
            assert_eq!(
                SetDIBitsToDevice(dc, 1, 0, 1, 1, 0, 0, 0, 1, bits, header, 0),
                1
            );
            assert_eq!(
                StretchDIBits(dc, 2, 0, 1, 1, 0, 0, 1, 1, bits, header, 0, SRCCOPY),
                1
            );
            assert_eq!(BitBlt(dc, 3, 0, 1, 1, src, 0, 0, SRCCOPY), TRUE);
            assert_eq!(StretchBlt(dc, 4, 0, 1, 1, src, 0, 0, 1, 1, SRCCOPY), TRUE);
            assert_eq!(
                [0, 1, 2, 3, 4].map(|x| GetPixel(dc, x, 0)),
                [0xff0000, 0xff0000, 0xff0000, 0xff, 0xff]
            );
            assert_eq!(SelectObject(dc, old), canvas);
            assert_eq!(SelectObject(src, prior), single);
            assert_eq!(DeleteObject(canvas), TRUE);
            assert_eq!(DeleteObject(single), TRUE);
            assert_eq!(DeleteDC(src), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(DeleteColorSpace(cs), TRUE);
        }
    }

    #[test]
    fn proof_snapshots_and_gamut_check_are_bounded_and_alias_safe() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let target = CreateCompatibleDC(0);
            let bmp = CreateCompatibleBitmap(dc, 1, 1);
            let prior = SelectObject(dc, bmp);
            let mut raw = swapped_space();
            raw[5..14].fill(0);
            assert_eq!(CreateColorSpaceW(raw.as_ptr().cast()), 0);
            raw[5] = 0x6000_0000;
            raw[9] = 0x4000_0000;
            raw[13] = 0x4000_0000;
            let cs = CreateColorSpaceW(raw.as_ptr().cast());
            let stock = SetColorSpace(dc, cs);
            assert_ne!(stock, 0);
            let mut bgr = [0u8, 0, 0, 0, 0, 255, 0xaa];
            let p = bgr.as_mut_ptr();
            assert_eq!(CheckColorsInGamut(dc, p, p.add(3), 2), TRUE);
            assert_eq!(&bgr[3..], &[0, 255, 255, 0xaa]);
            assert_eq!(CheckColorsInGamut(dc, null(), p, 1), FALSE);
            assert_eq!(SetICMMode(dc, ICM_ON), ICM_ON);
            let mapped = SetPixel(dc, 0, 0, 64);
            assert_eq!(mapped & 0xffff, 0xff);
            assert!((43..=49).contains(&(mapped >> 16)), "Got {mapped:#x}");
            assert_eq!(SetICMMode(dc, ICM_OFF), ICM_OFF);
            assert_eq!(SetColorSpace(dc, stock), cs);
            assert_eq!(DeleteColorSpace(cs), TRUE);
            assert_eq!(ColorMatchToTarget(dc, target, 1), FALSE);
            assert_eq!(SetICMMode(dc, ICM_ON), ICM_ON);
            assert_eq!(SetICMMode(target, ICM_ON), ICM_ON);
            assert_eq!(ColorMatchToTarget(dc, dc, 1), FALSE);
            assert_eq!(ColorMatchToTarget(dc, target, 1), TRUE);
            assert_eq!(ColorMatchToTarget(target, dc, 1), FALSE);
            let swapped = CreateColorSpaceW(swapped_space().as_ptr().cast());
            assert_eq!(SetColorSpace(dc, swapped), stock);
            assert_eq!(GetNearestColor(dc, 0xff), 0xff);
            assert_eq!(ColorMatchToTarget(dc, target, 2), TRUE);
            assert_eq!(GetNearestColor(dc, 0xff), 0xff0000);
            assert_eq!(ColorMatchToTarget(dc, target, 3), TRUE);
            assert_eq!(ColorMatchToTarget(dc, target, 3), FALSE);
            assert_eq!(SetColorSpace(dc, stock), swapped);
            assert_eq!(DeleteColorSpace(swapped), TRUE);
            assert_eq!(DeleteDC(target), TRUE);
            assert_eq!(SelectObject(dc, prior), bmp);
            assert_eq!(DeleteObject(bmp), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
