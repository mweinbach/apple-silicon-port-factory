//! Retail Windows 10 x64 `gdi32.dll` ordinal-only uniqueness query exports
//! (`#1004`, `#1015`, `#1016`).
//!
//! # Factual ABI & behavior evidence (retail Windows 10 x64 `gdi32.dll`, `llvm-objdump -p/-d` + PDB map)
//! - `#1004` (`DrvQueryAdapterPopulationUniqueness`, RVA `0x5b70`, ordinal-only;
//!   matches Wine 12 `gdi32.spec` `1004 stub @`):
//!   `() -> u32`. Loads `pGdiSharedMemory` (`0x180024778`), returns the `u32`
//!   uniqueness counter at `+0x1800a0`, and does not modify `TEB.LastErrorValue`.
//! - `#1015` (`DrvQueryPrivateDisplayChangeUniqueness`, RVA `0xdb80`, ordinal-only;
//!   matches Wine 12 `gdi32.spec` `1015 stub @`):
//!   `() -> u32`. Loads `pGdiSharedMemory` (`0x180024778`), returns the `u32`
//!   uniqueness counter at `+0x180290`, and does not modify `TEB.LastErrorValue`.
//! - `#1016` (`DrvQueryMonitorUniqueness`, RVA `0x6ac0`, ordinal-only;
//!   matches Wine 12 `gdi32.spec` `1016 stub @`):
//!   `() -> u32`. Loads `pGdiSharedMemory` (`0x180024778`), returns the `u32`
//!   uniqueness counter at `+0x1800a8`, and does not modify `TEB.LastErrorValue`.
//! - For comparison, already-implemented `GdiEntry13` / `DdQueryDisplaySettingsUniqueness`
//!   (RVA `0x4540`, `legacy.rs`) uses the identical 3-instruction sequence reading
//!   `pGdiSharedMemory + 0x180090`.
//!
//! # Guest-local tracking model
//! - `#1004` advances monotonically (non-zero, wrapping `u32::MAX -> 1`) whenever the
//!   observable guest graphics adapter population (`dxgi::adapter::adapter_luid()` and
//!   `UMD_DRIVER_VERSION`) changes.
//! - `#1015` advances monotonically whenever the observable guest display configuration
//!   changes: physical display topology (`macos::display`), active guest CCD paths/modes
//!   (`user32::monitor::QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`), or per-source DPI
//!   overrides (`user32::monitor::dpi_for_source`). Pure work-area shifts do not bump it.
//! - `#1016` advances monotonically whenever the observable guest monitor set, bounds
//!   (`rcMonitor`), work area (`rcWork`), primary flags, or per-monitor DPI changes.
//!
//! # Documented limits & intentionally withheld `gdi32.dll` Wine 12 stubs
//! - `#1000`..`#1003`, `#1005`..`#1010`, `#1013`, `#1014` (`Dwm*` HL-surface/compositor
//!   remoting exports) are pure delay-load jumps (or for `#1008`, an API-set presence
//!   wrapper) with no implementation body or verifiable struct ABI in `gdi32.dll` and no
//!   guest `HLSURF` kernel compositor object; `#1000` and `#1014` are also probed by
//!   `exception_wine_stub.c`.
//! - `DeviceCapabilitiesExA` (`#1422`), `DeviceCapabilitiesExW` (`#1423`, forwarded to
//!   `ext-ms-win-gdi-desktop-l1-1-0.DeviceCapabilitiesExA`), `GdiPlayDCScript` (`#1593`),
//!   `GdiPlayJournal` (`#1595`), `GdiPlayScript` (`#1598`), and `gdiPlaySpoolStream`
//!   (`#1998`) are pure delay-load/forwarder stubs to retired failure-only implementations
//!   outside `gdi32.dll`.
//! - The remaining 31 Wine 12 stubs (`ByeByeGDI`, `DeviceCapabilitiesEx`,
//!   `FreeImageColorMatcher`, `LoadImageColorMatcherA/W`, `GdiAssociateObject`,
//!   `GdiCreateLocal*`, `GdiDeleteLocalObject`, `GdiGetLocalBitmap`, `GdiDci*`,
//!   `GdiWinWatch*`, `GetCharWidthWOW`, `GetFontResourceInfo`, `pstackConnect`) are absent
//!   from retail x64 `gdi32.dll` and `gdi32.map`.
//! - All three uniqueness counters are process-local guest observations; no host identity,
//!   network, or policy data is exposed, and there is no cross-process `pGdiSharedMemory`
//!   section.

use crate::dxgi::adapter;
use crate::macos::display::{self, DisplayMode};
use crate::types::FALSE;
use crate::user32::{monitor, RECT};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
const DISPLAYCONFIG_PATH_INFO_SIZE: usize = 72;
const DISPLAYCONFIG_MODE_INFO_SIZE: usize = 64;
const MONITORINFO_SIZE: u32 = 40;
const MAX_SNAPSHOT_PATHS: usize = 256;
const MAX_SNAPSHOT_MODES: usize = 512;

struct Stamp<T> {
    generation: u32,
    last: Option<T>,
}

impl<T> Default for Stamp<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            last: None,
        }
    }
}

impl<T: PartialEq> Stamp<T> {
    fn observe(&mut self, next: T) -> u32 {
        if self.generation == 0 || self.last.as_ref() != Some(&next) {
            self.generation = self.generation.wrapping_add(1).max(1);
            self.last = Some(next);
        }
        self.generation
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AdapterSnapshot {
    adapter_luid: u64,
    umd_version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HardwareTopologyEntry {
    id: u32,
    primary: bool,
    rect: RECT,
    scale_bits: u64,
    refresh_num: u32,
    refresh_den: u32,
    native_modes: Vec<DisplayMode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DisplayChangeSnapshot {
    hardware: Vec<HardwareTopologyEntry>,
    ccd_paths: Vec<u8>,
    ccd_modes: Vec<u8>,
    source_dpis: Vec<Option<u32>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MonitorEntry {
    id: u32,
    primary: bool,
    flags: u32,
    rect: RECT,
    work: RECT,
    dpi: u32,
    scale_bits: u64,
    refresh_num: u32,
    refresh_den: u32,
}

fn capture_adapter_snapshot() -> AdapterSnapshot {
    AdapterSnapshot {
        adapter_luid: adapter::adapter_luid(),
        umd_version: adapter::UMD_DRIVER_VERSION,
    }
}

unsafe fn capture_display_change_snapshot() -> DisplayChangeSnapshot {
    let monitors = display::get().monitors;
    let hardware: Vec<HardwareTopologyEntry> = monitors
        .iter()
        .map(|m| HardwareTopologyEntry {
            id: m.id,
            primary: m.primary,
            rect: m.rect,
            scale_bits: m.scale_factor.to_bits(),
            refresh_num: m.refresh_num,
            refresh_den: m.refresh_den,
            native_modes: m.native_modes.clone(),
        })
        .collect();

    let source_dpis: Vec<Option<u32>> = (0..monitors.len()).map(monitor::dpi_for_source).collect();

    let mut ccd_paths = Vec::new();
    let mut ccd_modes = Vec::new();
    let mut np: u32 = 0;
    let mut nm: u32 = 0;
    if monitor::GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) == 0
        && np > 0
        && nm > 0
        && (np as usize) <= MAX_SNAPSHOT_PATHS
        && (nm as usize) <= MAX_SNAPSHOT_MODES
    {
        if let (Some(path_bytes), Some(mode_bytes)) = (
            (np as usize).checked_mul(DISPLAYCONFIG_PATH_INFO_SIZE),
            (nm as usize).checked_mul(DISPLAYCONFIG_MODE_INFO_SIZE),
        ) {
            let mut paths = vec![0u8; path_bytes];
            let mut modes = vec![0u8; mode_bytes];
            let mut out_np = np;
            let mut out_nm = nm;
            if monitor::QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut out_np,
                paths.as_mut_ptr(),
                &mut out_nm,
                modes.as_mut_ptr(),
                null_mut(),
            ) == 0
            {
                let used_paths = (out_np as usize)
                    .saturating_mul(DISPLAYCONFIG_PATH_INFO_SIZE)
                    .min(paths.len());
                let used_modes = (out_nm as usize)
                    .saturating_mul(DISPLAYCONFIG_MODE_INFO_SIZE)
                    .min(modes.len());
                paths.truncate(used_paths);
                modes.truncate(used_modes);
                ccd_paths = paths;
                ccd_modes = modes;
            }
        }
    }

    DisplayChangeSnapshot {
        hardware,
        ccd_paths,
        ccd_modes,
        source_dpis,
    }
}

unsafe fn capture_monitor_snapshot() -> Vec<MonitorEntry> {
    let monitors = display::get().monitors;
    let mut out = Vec::with_capacity(monitors.len());
    for m in monitors {
        let mut rect = m.rect;
        let mut work = m.work;
        let mut flags = if m.primary { 1u32 } else { 0u32 };
        let mut dpi = m.dpi();

        let hmon = monitor::hmonitor_for_id(m.id);
        if hmon != 0 {
            let mut mi = [0u8; MONITORINFO_SIZE as usize];
            mi.as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(MONITORINFO_SIZE);
            if monitor::GetMonitorInfoW(hmon, mi.as_mut_ptr()) != FALSE {
                rect = mi.as_ptr().add(4).cast::<RECT>().read_unaligned();
                work = mi.as_ptr().add(20).cast::<RECT>().read_unaligned();
                flags = mi.as_ptr().add(36).cast::<u32>().read_unaligned();
            }
            if let Some(live_dpi) = monitor::dpi_for_monitor(hmon) {
                dpi = live_dpi;
            }
        }

        out.push(MonitorEntry {
            id: m.id,
            primary: m.primary,
            flags,
            rect,
            work,
            dpi,
            scale_bits: m.scale_factor.to_bits(),
            refresh_num: m.refresh_num,
            refresh_den: m.refresh_den,
        });
    }
    out
}

/// Retail `#1004` (`DrvQueryAdapterPopulationUniqueness`, RVA `0x5b70`, ordinal-only).
pub(super) unsafe extern "win64" fn DrvQueryAdapterPopulationUniqueness() -> u32 {
    static STAMP: OnceLock<Mutex<Stamp<AdapterSnapshot>>> = OnceLock::new();
    let saved_err = crate::teb::last_error();
    let snapshot = capture_adapter_snapshot();
    let stamp = STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(snapshot);
    crate::teb::set_last_error(saved_err);
    stamp
}

/// Retail `#1015` (`DrvQueryPrivateDisplayChangeUniqueness`, RVA `0xdb80`, ordinal-only).
pub(super) unsafe extern "win64" fn DrvQueryPrivateDisplayChangeUniqueness() -> u32 {
    static STAMP: OnceLock<Mutex<Stamp<DisplayChangeSnapshot>>> = OnceLock::new();
    let saved_err = crate::teb::last_error();
    let snapshot = capture_display_change_snapshot();
    let stamp = STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(snapshot);
    crate::teb::set_last_error(saved_err);
    stamp
}

/// Retail `#1016` (`DrvQueryMonitorUniqueness`, RVA `0x6ac0`, ordinal-only).
pub(super) unsafe extern "win64" fn DrvQueryMonitorUniqueness() -> u32 {
    static STAMP: OnceLock<Mutex<Stamp<Vec<MonitorEntry>>>> = OnceLock::new();
    let saved_err = crate::teb::last_error();
    let snapshot = capture_monitor_snapshot();
    let stamp = STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(snapshot);
    crate::teb::set_last_error(saved_err);
    stamp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::display::{build_displays, ScreenDesc};
    use std::ptr::null;

    const SDC_TOPOLOGY_INTERNAL: u32 = 0x0000_0001;
    const SDC_USE_SUPPLIED: u32 = 0x0000_0020;
    const SDC_VALIDATE: u32 = 0x0000_0040;
    const SDC_APPLY: u32 = 0x0000_0080;
    const SDC_SAVE_TO_DATABASE: u32 = 0x0000_0200;
    const ERROR_BAD_CONFIGURATION: i32 = 1610;
    const DC_SET_TARGET_PERSISTENCE: u32 = 5;

    fn screen(id: u32, w: f64, h: f64, vis_h: f64) -> ScreenDesc {
        ScreenDesc {
            id,
            frame_pt: (0.0, 0.0, w, h),
            visible_pt: (0.0, 0.0, w, vis_h),
            backing_scale: 1.0,
            refresh_hz: 60,
            name: format!("RetailTest-{id}"),
        }
    }

    #[test]
    fn retail_ordinals_resolve_by_ordinal_only() {
        let adapter_fn: unsafe extern "win64" fn() -> u32 = DrvQueryAdapterPopulationUniqueness;
        let display_fn: unsafe extern "win64" fn() -> u32 = DrvQueryPrivateDisplayChangeUniqueness;
        let monitor_fn: unsafe extern "win64" fn() -> u32 = DrvQueryMonitorUniqueness;

        for (ord, private_name, ptr) in [
            (
                1004u16,
                "DrvQueryAdapterPopulationUniqueness",
                adapter_fn as *const (),
            ),
            (
                1015u16,
                "DrvQueryPrivateDisplayChangeUniqueness",
                display_fn as *const (),
            ),
            (
                1016u16,
                "DrvQueryMonitorUniqueness",
                monitor_fn as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("gdi32.dll", ord), Some(ptr));
            assert_eq!(crate::lookup("gdi32.dll", private_name), None);
            assert_eq!(crate::lookup("gdi32.dll", &format!("#{ord}")), None);
        }
    }

    #[test]
    fn stamp_is_monotonic_nonzero_and_wraps_past_zero() {
        let mut stamp: Stamp<u32> = Stamp::default();
        assert_eq!(stamp.observe(10), 1);
        assert_eq!(stamp.observe(10), 1);
        assert_eq!(stamp.observe(20), 2);
        assert_eq!(stamp.observe(20), 2);
        // Reverting to an earlier state still advances monotonically.
        assert_eq!(stamp.observe(10), 3);

        stamp.generation = u32::MAX;
        assert_eq!(stamp.observe(10), u32::MAX);
        assert_eq!(stamp.observe(30), 1);
    }

    #[test]
    fn adapter_population_uniqueness_tracks_changes_and_preserves_last_error() {
        let mut stamp: Stamp<AdapterSnapshot> = Stamp::default();
        let base = AdapterSnapshot {
            adapter_luid: 0x1001,
            umd_version: adapter::UMD_DRIVER_VERSION,
        };
        assert_eq!(stamp.observe(base.clone()), 1);
        assert_eq!(stamp.observe(base.clone()), 1);
        assert_eq!(
            stamp.observe(AdapterSnapshot {
                adapter_luid: 0x2002,
                ..base
            }),
            2
        );
        assert_eq!(
            stamp.observe(AdapterSnapshot {
                adapter_luid: 0x2002,
                umd_version: adapter::UMD_DRIVER_VERSION + 1,
            }),
            3
        );
        assert_eq!(
            stamp.observe(AdapterSnapshot {
                adapter_luid: 0,
                umd_version: adapter::UMD_DRIVER_VERSION + 1,
            }),
            4
        );

        unsafe {
            crate::teb::set_last_error(0x1357_2468);
            let a0 = DrvQueryAdapterPopulationUniqueness();
            let a1 = DrvQueryAdapterPopulationUniqueness();
            assert_ne!(a0, 0);
            assert_eq!(a0, a1);
            assert_eq!(crate::teb::last_error(), 0x1357_2468);
        }
    }

    #[test]
    fn display_change_and_monitor_uniqueness_distinguish_work_area_and_topology() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let base = build_displays(&[screen(9101, 1920.0, 1080.0, 1040.0)], 28.0, true);
        let work_shift = build_displays(&[screen(9101, 1920.0, 1080.0, 1000.0)], 28.0, true);
        let resized = build_displays(&[screen(9101, 2560.0, 1440.0, 1400.0)], 28.0, true);
        let dual = build_displays(
            &[
                screen(9101, 2560.0, 1440.0, 1400.0),
                ScreenDesc {
                    id: 9102,
                    frame_pt: (2560.0, 0.0, 1280.0, 720.0),
                    visible_pt: (2560.0, 0.0, 1280.0, 700.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "RetailTest-9102".into(),
                },
            ],
            28.0,
            true,
        );

        let (a0, d0, m0) = display::with_test_displays(base, || unsafe {
            crate::teb::set_last_error(0x0bad_f00d);
            let a = DrvQueryAdapterPopulationUniqueness();
            let d = DrvQueryPrivateDisplayChangeUniqueness();
            let m = DrvQueryMonitorUniqueness();
            assert_ne!(a, 0);
            assert_ne!(d, 0);
            assert_ne!(m, 0);
            // Repeated polling without state change is stable and preserves LastError.
            assert_eq!(DrvQueryAdapterPopulationUniqueness(), a);
            assert_eq!(DrvQueryPrivateDisplayChangeUniqueness(), d);
            assert_eq!(DrvQueryMonitorUniqueness(), m);
            assert_eq!(crate::teb::last_error(), 0x0bad_f00d);
            (a, d, m)
        });

        // Work-area-only change bumps monitor uniqueness (#1016) but not display-change (#1015)
        // or adapter-population (#1004).
        let (a1, d1, m1) = display::with_test_displays(work_shift, || unsafe {
            let a = DrvQueryAdapterPopulationUniqueness();
            let d = DrvQueryPrivateDisplayChangeUniqueness();
            let m = DrvQueryMonitorUniqueness();
            assert_eq!(a, a0);
            assert_eq!(d, d0);
            assert_ne!(m, m0);
            assert_eq!(DrvQueryMonitorUniqueness(), m);
            (a, d, m)
        });

        // Resolution change bumps both #1015 and #1016 while leaving #1004 unchanged.
        let (a2, d2, m2) = display::with_test_displays(resized, || unsafe {
            let a = DrvQueryAdapterPopulationUniqueness();
            let d = DrvQueryPrivateDisplayChangeUniqueness();
            let m = DrvQueryMonitorUniqueness();
            assert_eq!(a, a1);
            assert_ne!(d, d1);
            assert_ne!(m, m1);
            assert_eq!(DrvQueryPrivateDisplayChangeUniqueness(), d);
            assert_eq!(DrvQueryMonitorUniqueness(), m);
            (a, d, m)
        });

        // Attaching a second monitor bumps both #1015 and #1016.
        display::with_test_displays(dual, || unsafe {
            assert_eq!(DrvQueryAdapterPopulationUniqueness(), a2);
            let d3 = DrvQueryPrivateDisplayChangeUniqueness();
            let m3 = DrvQueryMonitorUniqueness();
            assert_ne!(d3, d2);
            assert_ne!(m3, m2);
        });
    }

    #[test]
    fn guest_ccd_and_work_area_mutations_update_uniqueness_stamps() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let d = build_displays(&[screen(9201, 1920.0, 1080.0, 1040.0)], 28.0, true);

        display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut paths = [0x21u8; DISPLAYCONFIG_PATH_INFO_SIZE + 2];
                let mut modes = [0x43u8; DISPLAYCONFIG_MODE_INFO_SIZE * 2 + 2];
                let p = paths.as_mut_ptr().add(1);
                let m = modes.as_mut_ptr().add(1);
                let (mut np, mut nm) = (1u32, 2u32);
                assert_eq!(
                    monitor::QueryDisplayConfig(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut np,
                        p,
                        &mut nm,
                        m,
                        null_mut(),
                    ),
                    0
                );
                assert_eq!((np, nm), (1, 2));
                let luid = p.cast::<u64>().read_unaligned();

                let a0 = DrvQueryAdapterPopulationUniqueness();
                let d0 = DrvQueryPrivateDisplayChangeUniqueness();
                let m0 = DrvQueryMonitorUniqueness();

                // Negative: validate-only SetDisplayConfig must not bump any counter.
                p.add(32).cast::<u32>().write_unaligned(u32::MAX);
                m.add(16).cast::<u32>().write_unaligned(1280);
                m.add(20).cast::<u32>().write_unaligned(720);
                assert_eq!(
                    monitor::SetDisplayConfig(np, p, 1, m, SDC_VALIDATE | SDC_USE_SUPPLIED),
                    0
                );
                assert_eq!(DrvQueryAdapterPopulationUniqueness(), a0);
                assert_eq!(DrvQueryPrivateDisplayChangeUniqueness(), d0);
                assert_eq!(DrvQueryMonitorUniqueness(), m0);

                // Negative: rejected invalid mode must not bump any counter.
                m.add(16).cast::<u32>().write_unaligned(1291);
                assert_eq!(
                    monitor::SetDisplayConfig(
                        np,
                        p,
                        1,
                        m,
                        SDC_APPLY | SDC_USE_SUPPLIED | SDC_SAVE_TO_DATABASE,
                    ),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!(DrvQueryAdapterPopulationUniqueness(), a0);
                assert_eq!(DrvQueryPrivateDisplayChangeUniqueness(), d0);
                assert_eq!(DrvQueryMonitorUniqueness(), m0);

                // Positive: applying a valid guest mode bumps #1015 and #1016, not #1004.
                m.add(16).cast::<u32>().write_unaligned(1280);
                assert_eq!(
                    monitor::SetDisplayConfig(np, p, 1, m, SDC_APPLY | SDC_USE_SUPPLIED),
                    0
                );
                let d1 = DrvQueryPrivateDisplayChangeUniqueness();
                let m1 = DrvQueryMonitorUniqueness();
                assert_eq!(DrvQueryAdapterPopulationUniqueness(), a0);
                assert_ne!(d1, d0);
                assert_ne!(m1, m0);

                // Positive: monitor work-area change bumps #1016 only.
                let hmon = monitor::hmonitor_for_id(9201);
                assert_ne!(hmon, 0);
                assert_eq!(
                    monitor::set_monitor_work_area(hmon, RECT::new(0, 0, 1280, 680)),
                    Some(true)
                );
                let m2 = DrvQueryMonitorUniqueness();
                assert_eq!(DrvQueryAdapterPopulationUniqueness(), a0);
                assert_eq!(DrvQueryPrivateDisplayChangeUniqueness(), d1);
                assert_ne!(m2, m1);

                // Positive: target boot persistence change bumps #1015 only.
                let mut pkt_raw = [0x5au8; 26];
                let pkt = pkt_raw.as_mut_ptr().add(1);
                pkt.cast::<u32>().write_unaligned(DC_SET_TARGET_PERSISTENCE);
                pkt.add(4).cast::<u32>().write_unaligned(24);
                pkt.add(8).cast::<u64>().write_unaligned(luid);
                pkt.add(16).cast::<u32>().write_unaligned(0);
                pkt.add(20).cast::<u32>().write_unaligned(1);
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(pkt.cast()), 0);
                let d2 = DrvQueryPrivateDisplayChangeUniqueness();
                assert_ne!(d2, d1);
                assert_eq!(DrvQueryMonitorUniqueness(), m2);
                assert_eq!(DrvQueryAdapterPopulationUniqueness(), a0);

                // Cleanly restore persistence and display topology.
                pkt.add(20).cast::<u32>().write_unaligned(0);
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(pkt.cast()), 0);
                assert_eq!(
                    monitor::SetDisplayConfig(
                        0,
                        null(),
                        0,
                        null(),
                        SDC_TOPOLOGY_INTERNAL | SDC_APPLY
                    ),
                    0
                );
                assert_eq!(
                    (
                        paths[0],
                        paths[DISPLAYCONFIG_PATH_INFO_SIZE + 1],
                        modes[0],
                        modes[DISPLAYCONFIG_MODE_INFO_SIZE * 2 + 1]
                    ),
                    (0x21, 0x21, 0x43, 0x43)
                );
                assert_eq!((pkt_raw[0], pkt_raw[25]), (0x5a, 0x5a));
            });
        });
    }
}
