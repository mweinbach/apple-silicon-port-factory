//! SetDisplayConfig for the guest desktop. The exposed paths are a
//! one-to-one mapping from active monitors to source and target IDs.
//! Validate a complete candidate before committing. No host display mode
//! is changed. A physical monitor-cache change invalidates the session
//! database and any temporary configuration.
//!
//! Contract from Microsoft Learn SetDisplayConfig and the QueryDisplayConfig
//! layout in the parent module (Wine 12 include/wingdi.h).

use super::*;
use std::collections::HashMap;

const INVALID: i32 = e::INVALID_PARAMETER as i32;
const BAD_CONFIG: i32 = 1610;
const TOPOLOGY: u32 = 0x0f;
const TOPOLOGY_SUPPLIED: u32 = 0x10;
const USE_SUPPLIED: u32 = 0x20;
const VALIDATE: u32 = 0x40;
const APPLY: u32 = 0x80;
const NO_OPTIMIZATION: u32 = 0x100;
const SAVE: u32 = 0x200;
const ALLOW_CHANGES: u32 = 0x400;
const PERSIST: u32 = 0x800;
const ENUMERATE: u32 = 0x1000;
const REORDER: u32 = 0x2000;
const VIRTUAL: u32 = 0x8000;
const REFRESH_AWARE: u32 = 0x20000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TargetDeviceState {
    boot_persistence: bool,
    disable_virtual_resolution: bool,
}

/// Standard Windows CCD source DPI scale percentages (`100%..=500%`, matching
/// Wine 12 `dlls/user32/tests/monitor.c` `test_DisplayConfigSetDeviceInfo`).
const DPI_SCALE_PERCENT: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

fn recommended_scale_index(m: &Monitor) -> usize {
    let pct = ((u64::from(m.dpi().max(96)) * 100 + 48) / 96) as u32;
    DPI_SCALE_PERCENT
        .iter()
        .enumerate()
        .min_by_key(|&(_, &s)| s.abs_diff(pct))
        .map_or(0, |(idx, _)| idx)
}

fn dpi_scale_bounds(m: &Monitor) -> (usize, i32, i32) {
    let rec = recommended_scale_index(m);
    let min_rel = -(rec as i32);
    let max_rel = (DPI_SCALE_PERCENT.len() - 1 - rec) as i32;
    (rec, min_rel, max_rel)
}

struct Session {
    hardware: Vec<Monitor>,
    active: Vec<Monitor>,
    database: Vec<Monitor>,
    targets: Vec<TargetDeviceState>,
    source_dpi_steps: Vec<Option<i32>>,
}

impl Session {
    fn from_hardware(hardware: Vec<Monitor>) -> Self {
        let len = hardware.len();
        Self {
            active: hardware.clone(),
            database: hardware.clone(),
            hardware,
            targets: vec![TargetDeviceState::default(); len],
            source_dpi_steps: vec![None; len],
        }
    }

    fn is_default(&self) -> bool {
        self.active == self.hardware
            && self.database == self.hardware
            && self.targets.iter().all(|t| *t == TargetDeviceState::default())
            && self.source_dpi_steps.iter().all(Option::is_none)
    }
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

// The fallback desktop starts on the guest QPC timeline. A committed mode
// change starts a new refresh interval, including when restoring defaults.
// Read and write the origin under SESSION along with the active mode.
static RASTER_ORIGIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Active height, elapsed ticks within the refresh, and refresh period.
/// KMT scanline reads and DXGI/KMT vblank waits share this software clock.
pub(crate) fn headless_raster(display_id: u32) -> Option<(u32, u64, u64)> {
    use crate::kernel32::time::{interrupt_time_100ns, QPC_FREQUENCY};
    if !display::is_headless() {
        return None;
    }
    let hardware = display::monitors();
    let state = SESSION.lock().unwrap();
    let active = state.as_ref().filter(|s| s.hardware == hardware)
        .map_or(&hardware, |s| &s.active);
    let m = active.iter().find(|m| m.id == display_id)?;
    if !display::is_headless() {
        return None;
    }
    let (num, den) = m.refresh_rational();
    let period = (QPC_FREQUENCY as u64 * u64::from(den) / u64::from(num)).max(1);
    let now = interrupt_time_100ns();
    let mut origin = RASTER_ORIGIN.load(std::sync::atomic::Ordering::Relaxed);
    if origin == 0 || now < origin {
        origin = now;
        RASTER_ORIGIN.store(origin, std::sync::atomic::Ordering::Relaxed);
    }
    let elapsed = now - origin;
    Some((m.rect.height() as u32, elapsed % period, period))
}

fn sync_session<'a>(slot: &'a mut Option<Session>, hardware: &[Monitor]) -> Option<&'a mut Session> {
    if slot.as_ref().is_some_and(|s| s.hardware != hardware) {
        *slot = None;
    }
    slot.as_mut()
}

fn ensure_session(slot: &mut Option<Session>, hardware: Vec<Monitor>) -> &mut Session {
    if slot.as_ref().is_some_and(|s| s.hardware != hardware) {
        *slot = None;
    }
    slot.get_or_insert_with(|| Session::from_hardware(hardware))
}

pub(crate) fn monitors(database: bool) -> Vec<Monitor> {
    let current = display::monitors();
    let mut state = SESSION.lock().unwrap();
    if let Some(s) = sync_session(&mut state, &current) {
        return if database {
            s.database.clone()
        } else {
            s.active.clone()
        };
    }
    current
}

/// The shell's work area belongs to the active topology, not to the saved
/// display database. Revalidate the hardware ID and geometry under the lock.
pub(super) fn set_work_area(monitor: &Monitor, work: RECT) -> bool {
    let current = display::monitors();
    let mut state = SESSION.lock().unwrap();
    let session = ensure_session(&mut state, current);
    let Some(target) = session.active.iter_mut().find(|m| m.id == monitor.id) else {
        return false;
    };
    if target.rect != monitor.rect || target.rect.intersect(&work) != Some(work) {
        return false;
    }
    target.work = work;
    if session.is_default() {
        *state = None;
    }
    true
}

pub(crate) fn target_boot_persistence(id: usize) -> bool {
    let current = display::monitors();
    let mut state = SESSION.lock().unwrap();
    sync_session(&mut state, &current)
        .and_then(|s| s.targets.get(id))
        .is_some_and(|t| t.boot_persistence)
}

pub(super) fn set_target_boot_persistence(id: usize, enabled: bool) -> bool {
    let current = display::monitors();
    if id >= current.len() {
        return false;
    }
    let mut state = SESSION.lock().unwrap();
    let session = ensure_session(&mut state, current);
    session.targets[id].boot_persistence = enabled;
    if session.is_default() {
        *state = None;
    }
    true
}

pub(super) fn target_disable_virtual_resolution(id: usize) -> bool {
    let current = display::monitors();
    let mut state = SESSION.lock().unwrap();
    sync_session(&mut state, &current)
        .and_then(|s| s.targets.get(id))
        .is_some_and(|t| t.disable_virtual_resolution)
}

pub(super) fn set_target_disable_virtual_resolution(id: usize, disabled: bool) -> bool {
    let current = display::monitors();
    if id >= current.len() {
        return false;
    }
    let mut state = SESSION.lock().unwrap();
    let session = ensure_session(&mut state, current);
    session.targets[id].disable_virtual_resolution = disabled;
    if session.is_default() {
        *state = None;
    }
    true
}

pub(super) fn source_dpi_scale(id: usize) -> Option<(i32, i32, i32)> {
    let current = display::monitors();
    let hw = current.get(id)?;
    let (_, min_rel, max_rel) = dpi_scale_bounds(hw);
    let mut state = SESSION.lock().unwrap();
    let cur_rel = sync_session(&mut state, &current)
        .and_then(|s| s.source_dpi_steps.get(id).copied().flatten())
        .unwrap_or(0);
    Some((min_rel, cur_rel, max_rel))
}

pub(super) fn set_source_dpi_scale(id: usize, rel_step: i32) -> Result<(), i32> {
    set_dpi_steps(Some(id), rel_step)
}

/// Validate every affected source first, then publish all step changes
/// under a single session lock. Readers never observe a partial topology.
pub(crate) fn set_dpi_steps(source: Option<usize>, rel_step: i32) -> Result<(), i32> {
    let current = display::monitors();
    if current.is_empty() || source.is_some_and(|i| i >= current.len()) {
        return Err(err::ERROR_GEN_FAILURE as i32);
    }
    let ids = source.map_or(0..current.len(), |id| id..id + 1);
    for id in ids.clone() {
        let (_, min_rel, max_rel) = dpi_scale_bounds(&current[id]);
        if !(min_rel..=max_rel).contains(&rel_step) {
            return Err(INVALID);
        }
    }
    let mut state = SESSION.lock().unwrap();
    let session = ensure_session(&mut state, current);
    for id in ids {
        let hw = &session.hardware[id];
        session.source_dpi_steps[id] = (rel_step != 0).then_some(rel_step);
        session.active[id].scale_factor = if rel_step == 0 {
            hw.scale_factor
        } else {
            let index = (recommended_scale_index(hw) as i32 + rel_step) as usize;
            DPI_SCALE_PERCENT[index] as f64 / 100.0
        };
    }
    if session.is_default() {
        *state = None;
    }
    Ok(())
}

fn topology(monitors: &[Monitor]) -> u32 {
    if monitors.len() > 1 {
        4
    } else {
        1
    }
}

type Path = [u32; DISPLAYCONFIG_PATH_INFO_SIZE / 4];
type Mode = [u32; DISPLAYCONFIG_MODE_INFO_SIZE / 4];

fn valid_flags(flags: u32) -> bool {
    let apply = flags & APPLY != 0;
    let supplied = flags & USE_SUPPLIED != 0;
    let supplied_paths = flags & TOPOLOGY_SUPPLIED != 0;
    let topology = flags & TOPOLOGY != 0;
    let accepted = TOPOLOGY
        | TOPOLOGY_SUPPLIED
        | USE_SUPPLIED
        | VALIDATE
        | APPLY
        | NO_OPTIMIZATION
        | SAVE
        | ALLOW_CHANGES
        | PERSIST
        | ENUMERATE
        | REORDER
        | VIRTUAL
        | REFRESH_AWARE;
    flags & !accepted == 0
        && (flags & VALIDATE != 0) != apply
        && supplied != (supplied_paths || topology)
        && (flags & NO_OPTIMIZATION == 0 || apply)
        && (flags & SAVE == 0 || supplied)
        && (flags & ENUMERATE == 0 || (apply && supplied))
        && (flags & PERSIST == 0 || topology)
        && (flags & REORDER == 0 || supplied_paths)
}

unsafe fn capture<T: Copy>(count: u32, base: *const T) -> Result<Vec<T>, i32> {
    if count == 0 {
        return if base.is_null() {
            Ok(Vec::new())
        } else {
            Err(INVALID)
        };
    }
    if count > 65535
        || !guest::valid(
            base as usize,
            count as usize * std::mem::size_of::<T>(),
            false,
        )
    {
        return Err(INVALID);
    }
    Ok((0..count as usize)
        .map(|i| base.add(i).read_unaligned())
        .collect())
}

fn u64_at(words: &[u32], index: usize) -> u64 {
    u64::from(words[index]) | (u64::from(words[index + 1]) << 32)
}

fn mode_at(modes: &[Mode], index: u32, kind: u32, id: u32) -> Result<Option<&Mode>, i32> {
    if index == u32::MAX {
        return Ok(None);
    }
    let mode = modes.get(index as usize).ok_or(INVALID)?;
    if mode[0] != kind || mode[1] != id {
        return Err(INVALID);
    }
    Ok(Some(mode))
}

fn rates_equal(a: (u32, u32), b: (u32, u32)) -> bool {
    u64::from(a.0) * u64::from(b.1) == u64::from(a.1) * u64::from(b.0)
}

fn apply_path(
    path: &Path,
    modes: &[Mode],
    flags: u32,
    hardware: &Monitor,
    candidate: &mut Monitor,
) -> Result<(), i32> {
    let id = path[2];
    let virtual_mode = path[17] & DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE != 0;
    if virtual_mode && flags & VIRTUAL == 0 {
        return Err(INVALID);
    }
    let unpack = |index: u32| if index == 0xffff { u32::MAX } else { index };
    let (src, tgt, image) = if virtual_mode {
        if path[3] & 0xffff != DISPLAYCONFIG_PATH_CLONE_GROUP_INVALID {
            return Err(BAD_CONFIG);
        }
        (
            unpack(path[3] >> 16),
            unpack(path[8] >> 16),
            unpack(path[8] & 0xffff),
        )
    } else {
        (path[3], path[8], u32::MAX)
    };
    let source = mode_at(modes, src, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, id)?;
    let target = mode_at(modes, tgt, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, id)?;
    let desktop = mode_at(modes, image, DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE, id)?;
    if source.is_none() && (target.is_some() || desktop.is_some()) {
        return Err(INVALID);
    }
    // No path can rotate, stretch, or clone a physical monitor. Accept
    // IDENTITY or PREFERRED scaling, and progressive/default scanning.
    if path[10] != 1 || !matches!(path[11], 1 | 128) || path[14] > 1 {
        return Err(BAD_CONFIG);
    }
    let mut rate = (path[12], path[13]);
    let mut width = candidate.rect.width() as u32;
    let mut height = candidate.rect.height() as u32;
    let mut left = candidate.rect.left;
    let mut top = candidate.rect.top;
    if let Some(s) = source {
        width = s[4];
        height = s[5];
        if width == 0 || height == 0 {
            return Err(INVALID);
        }
        if s[6] != 4 {
            return Err(BAD_CONFIG);
        }
        left = s[7] as i32;
        top = s[8] as i32;
        if hardware.primary && (left != 0 || top != 0) {
            return Err(BAD_CONFIG);
        }
    }
    let relax = flags & ALLOW_CHANGES != 0;
    if let Some(t) = target {
        let signal = (t[8], t[9]);
        if signal.1 == 0 || t[10] == 0 || t[11] == 0 {
            return Err(INVALID);
        }
        if !relax
            && ((t[10], t[11]) != (width, height)
                || t[15] > 1
                || t[12] != 0 && t[12] < t[10]
                || t[13] != 0 && t[13] < t[11])
        {
            return Err(BAD_CONFIG);
        }
        rate = signal;
    }
    if rate.0 != 0 && rate.1 == 0 {
        return Err(INVALID);
    }
    if let Some(d) = desktop {
        if d[4..14] != [width, height, 0, 0, width, height, 0, 0, width, height] {
            return Err(BAD_CONFIG);
        }
    }
    let supported = hardware.effective_modes(crate::macos::single_surface_mode());
    let matching = |entry: &&display::DisplayMode| entry.width == width && entry.height == height;
    let mode = supported
        .iter()
        .filter(matching)
        .find(|entry| rate.0 == 0 || rates_equal(rate, (entry.refresh_num, entry.refresh_den)))
        .or_else(|| {
            if relax {
                supported.iter().find(matching)
            } else {
                None
            }
        })
        .ok_or(BAD_CONFIG)?;
    let right = left.checked_add(width as i32).ok_or(BAD_CONFIG)?;
    let bottom = top.checked_add(height as i32).ok_or(BAD_CONFIG)?;
    let rect = RECT::new(left, top, right, bottom);
    if rect != hardware.rect
        && [left, top, right, bottom]
            .iter()
            .any(|n| i16::try_from(*n).is_err())
    {
        return Err(BAD_CONFIG);
    }
    // Moving a physical display would desynchronize native event geometry.
    if crate::macos::active()
        && (rect != hardware.rect
            || !rates_equal(
                hardware.refresh_rational(),
                (mode.refresh_num, mode.refresh_den),
            ))
    {
        return Err(BAD_CONFIG);
    }
    let old = hardware.rect;
    let work = hardware.work;
    let inset = RECT::new(
        left.saturating_add(work.left.saturating_sub(old.left)),
        top.saturating_add(work.top.saturating_sub(old.top)),
        right.saturating_sub(old.right.saturating_sub(work.right)),
        bottom.saturating_sub(old.bottom.saturating_sub(work.bottom)),
    );
    candidate.rect = rect;
    candidate.work = inset.intersect(&rect).unwrap_or(rect);
    candidate.refresh_hz = mode.refresh_hz_rounded();
    candidate.refresh_num = mode.refresh_num;
    candidate.refresh_den = mode.refresh_den;
    Ok(())
}

fn plan(
    paths: &[Path],
    modes: &[Mode],
    flags: u32,
    luid: u64,
    hardware: &[Monitor],
    mut result: Vec<Monitor>,
) -> Result<Vec<Monitor>, i32> {
    if flags & TOPOLOGY != 0 {
        if flags & topology(hardware) == 0 {
            return Err(BAD_CONFIG);
        }
        return Ok(result);
    }
    let mut ids = HashMap::new();
    for (index, mode) in modes.iter().enumerate() {
        if !matches!(mode[0], 1 | 2 | 3)
            || mode[1] as usize >= hardware.len()
            || u64_at(mode, 2) != luid
            || ids.insert((mode[0], mode[1]), index).is_some()
        {
            return Err(INVALID);
        }
    }
    let mut seen = vec![false; hardware.len()];
    for path in paths {
        if path[17] & DISPLAYCONFIG_PATH_ACTIVE == 0 {
            continue;
        }
        let index = path[2] as usize;
        if index >= hardware.len()
            || path[7] as usize >= hardware.len()
            || u64_at(path, 0) != luid
            || u64_at(path, 5) != luid
        {
            return Err(INVALID);
        }
        if path[17] & !(DISPLAYCONFIG_PATH_ACTIVE | DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE) != 0
            || path[2] != path[7]
            || seen[index]
        {
            return Err(BAD_CONFIG);
        }
        seen[index] = true;
        if flags & USE_SUPPLIED != 0 {
            apply_path(path, modes, flags, &hardware[index], &mut result[index])?;
        }
    }
    if seen.contains(&false) {
        return Err(BAD_CONFIG);
    }
    for (i, m) in result.iter().enumerate() {
        for previous in &result[..i] {
            if previous.rect.intersect(&m.rect).is_some() {
                return Err(BAD_CONFIG);
            }
        }
    }
    Ok(result)
}

unsafe fn set(np: u32, p: *const u8, nm: u32, m: *const u8, flags: u32) -> Result<(), i32> {
    if !valid_flags(flags) {
        return Err(INVALID);
    }
    let topology = flags & TOPOLOGY != 0;
    if (topology && (np != 0 || !p.is_null()))
        || (!topology && (np == 0 || p.is_null()))
        || (flags & USE_SUPPLIED == 0 && (nm != 0 || !m.is_null()))
    {
        return Err(INVALID);
    }
    let paths = capture(np, p.cast::<Path>())?;
    let modes = capture(nm, m.cast::<Mode>())?;
    if !misc::station::on_interactive_station() {
        return Err(err::ERROR_ACCESS_DENIED as i32);
    }
    let hardware = display::monitors();
    let luid = ccd_adapter_luid();
    let mut state = SESSION.lock().unwrap();
    let previous = state.as_ref().filter(|s| s.hardware == hardware);
    let active = previous.map_or(&hardware, |s| &s.active);
    let saved = previous.map_or(&hardware, |s| &s.database);
    let targets = previous
        .map(|s| s.targets.clone())
        .unwrap_or_else(|| vec![TargetDeviceState::default(); hardware.len()]);
    let source_dpi_steps = previous
        .map(|s| s.source_dpi_steps.clone())
        .unwrap_or_else(|| vec![None; hardware.len()]);
    let initial = if flags & USE_SUPPLIED != 0 {
        active
    } else {
        saved
    };
    let mut next = plan(&paths, &modes, flags, luid, &hardware, initial.clone())?;
    for (i, step) in source_dpi_steps.iter().enumerate() {
        if let Some(rel_step) = *step {
            let (rec, _, _) = dpi_scale_bounds(&hardware[i]);
            let target_idx = (rec as i32 + rel_step) as usize;
            next[i].scale_factor = DPI_SCALE_PERCENT[target_idx] as f64 / 100.0;
        }
    }
    if flags & VALIDATE != 0 {
        return Ok(());
    }
    let primary = next
        .iter()
        .find(|m| m.primary)
        .or_else(|| next.first())
        .ok_or(BAD_CONFIG)?
        .rect;
    let changed = *active != next || flags & NO_OPTIMIZATION != 0;
    if changed && display::is_headless() {
        RASTER_ORIGIN.store(
            crate::kernel32::time::interrupt_time_100ns(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
    let database = if flags & SAVE != 0 {
        next.clone()
    } else {
        saved.clone()
    };
    let candidate = Session {
        hardware,
        active: next,
        database,
        targets,
        source_dpi_steps,
    };
    *state = if candidate.is_default() {
        None
    } else {
        Some(candidate)
    };
    drop(state);
    if changed {
        window::broadcast_display_change(32, primary.width(), primary.height());
    }
    Ok(())
}

pub unsafe extern "win64" fn SetDisplayConfig(
    paths: u32,
    path_info: *const u8,
    modes: u32,
    mode_info: *const u8,
    flags: u32,
) -> i32 {
    set(paths, path_info, modes, mode_info, flags).map_or_else(|code| code, |()| 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn ccd_supplied_mode_validates_atomically_and_restores_database() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let d = display::build_displays_with_modes(
            &[display::ScreenDesc {
                id: 757,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                backing_scale: 1.0,
                refresh_hz: 60,
                name: "CCD display".into(),
            }],
            &[],
            28.0,
            true,
        );
        display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut paths = [0x21u8; 74];
                let mut modes = [0x43u8; 194];
                let p = paths.as_mut_ptr().add(1);
                let m = modes.as_mut_ptr().add(1);
                let (mut np, mut nm) = (1, 3);
                assert_eq!(
                    QueryDisplayConfig(0x12, &mut np, p, &mut nm, m, null_mut()),
                    0
                );
                assert_eq!(
                    SetDisplayConfig(np, p, nm, m, VALIDATE | USE_SUPPLIED | VIRTUAL),
                    0
                );
                assert_eq!(
                    SetDisplayConfig(np, p, nm, m, VALIDATE | APPLY | USE_SUPPLIED | VIRTUAL),
                    INVALID
                );
                assert_eq!(
                    SetDisplayConfig(np, p, nm, m, VALIDATE | USE_SUPPLIED),
                    INVALID
                );
                assert_eq!(QueryDisplayConfig(2, &mut np, p, &mut nm, m, null_mut()), 0);
                assert_eq!((np, nm), (1, 2));
                p.add(32).cast::<u32>().write_unaligned(u32::MAX);
                m.add(16).cast::<u32>().write_unaligned(1280);
                m.add(20).cast::<u32>().write_unaligned(720);
                assert_eq!(SetDisplayConfig(np, p, 1, m, VALIDATE | USE_SUPPLIED), 0);
                assert_eq!(primary_rect().width(), 1920);
                assert_eq!(SetDisplayConfig(np, p, 1, m, APPLY | USE_SUPPLIED), 0);
                assert_eq!(primary_rect().width(), 1280);
                assert_eq!(monitors(true)[0].rect.width(), 1920);
                assert_eq!(misc::virtual_screen().width(), 1280);
                m.add(16).cast::<u32>().write_unaligned(1291);
                assert_eq!(
                    SetDisplayConfig(np, p, 1, m, APPLY | USE_SUPPLIED | SAVE),
                    BAD_CONFIG
                );
                assert_eq!(primary_rect().width(), 1280);
                assert_eq!(SetDisplayConfig(0, null(), 0, null(), TOPOLOGY | APPLY), 0);
                assert_eq!(primary_rect().width(), 1920);
                assert_eq!(
                    (paths[0], paths[73], modes[0], modes[193]),
                    (0x21, 0x21, 0x43, 0x43)
                );
            })
        });
    }

    #[test]
    fn ccd_device_info_state_persists_across_set_display_config_and_resets_on_hw_change() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let d1 = display::build_displays_with_modes(
            &[display::ScreenDesc {
                id: 758,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                backing_scale: 1.0,
                refresh_hz: 60,
                name: "CCD State 1".into(),
            }],
            &[],
            28.0,
            true,
        );
        let d2 = display::build_displays_with_modes(
            &[display::ScreenDesc {
                id: 759,
                frame_pt: (0.0, 0.0, 2560.0, 1440.0),
                visible_pt: (0.0, 0.0, 2560.0, 1400.0),
                backing_scale: 2.0,
                refresh_hz: 120,
                name: "CCD State 2".into(),
            }],
            &[],
            28.0,
            true,
        );
        display::with_test_displays(d1, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                assert!(!target_boot_persistence(0));
                assert!(!target_disable_virtual_resolution(0));
                assert_eq!(source_dpi_scale(0), Some((0, 0, 11)));
                assert_eq!(primary_dpi(), 96);

                assert!(set_target_boot_persistence(0, true));
                assert!(set_target_disable_virtual_resolution(0, true));
                assert_eq!(set_source_dpi_scale(0, 4), Ok(())); // 200% -> 192 DPI
                assert_eq!(set_source_dpi_scale(0, -1), Err(INVALID));
                assert_eq!(set_source_dpi_scale(0, 12), Err(INVALID));
                assert_eq!(set_source_dpi_scale(9, 0), Err(err::ERROR_GEN_FAILURE as i32));
                assert!(!set_target_boot_persistence(9, true));

                assert!(target_boot_persistence(0));
                assert!(target_disable_virtual_resolution(0));
                assert_eq!(source_dpi_scale(0), Some((0, 4, 11)));
                assert_eq!(primary_dpi(), 192);

                // Applying a SetDisplayConfig topology restore must keep device-info overrides.
                assert_eq!(SetDisplayConfig(0, null(), 0, null(), TOPOLOGY | APPLY), 0);
                assert!(target_boot_persistence(0));
                assert!(target_disable_virtual_resolution(0));
                assert_eq!(source_dpi_scale(0), Some((0, 4, 11)));
                assert_eq!(primary_dpi(), 192);

                // Resetting back to defaults restores hardware DPI and clears session cleanly.
                assert!(set_target_boot_persistence(0, false));
                assert!(set_target_disable_virtual_resolution(0, false));
                assert_eq!(set_source_dpi_scale(0, 0), Ok(()));
                assert_eq!(primary_dpi(), 96);
                assert!(!target_boot_persistence(0));
                assert!(!target_disable_virtual_resolution(0));

                // Re-enable overrides so hardware-change invalidation is verified below.
                assert!(set_target_boot_persistence(0, true));
                assert_eq!(set_source_dpi_scale(0, 2), Ok(())); // 150% -> 144 DPI
                assert_eq!(primary_dpi(), 144);
            });
        });

        // Physical monitor cache change invalidates prior guest overrides.
        display::with_test_displays(d2, || {
            assert!(!target_boot_persistence(0));
            assert!(!target_disable_virtual_resolution(0));
            assert_eq!(source_dpi_scale(0), Some((-4, 0, 7)));
            assert_eq!(primary_dpi(), 192);
        });
    }
}
