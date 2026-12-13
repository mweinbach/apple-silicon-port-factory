// A CreateIC information context snapshots the guest spooler's virtual
// queue and merged DEVMODE. It has no drawable surface or host print job.
// ABI from Wine 12.0-rc2 include/wingdi.h, dlls/gdi32/dc.c and the local
// Winspool provider. No device driver binaries are loaded.
use super::*;
use crate::misc::winspool_drv::{devmode::*, state::spooler};

pub(super) struct Info {
    defaults: DEVMODEW,
    pub(super) current: DEVMODEW,
    paper_tenths: (i32, i32),
    dpi: (i32, i32),
    bits: i32,
}

impl std::fmt::Debug for Info {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrinterInfo")
            .field("paper", &self.paper_tenths)
            .field("dpi", &self.dpi)
            .field("bits", &self.bits)
            .finish_non_exhaustive()
    }
}
impl Info {
    fn from_mode(mode: &DEVMODEW, defaults: &DEVMODEW) -> Option<Self> {
        let mut paper = (i32::from(mode.dmPaperWidth), i32::from(mode.dmPaperLength));
        let dpi = (
            i32::from(mode.dmPrintQuality),
            i32::from(mode.dmYResolution),
        );
        if paper.0 < 10
            || paper.1 < 10
            || mode.dmScale != 100
            || !SUPPORTED_RESOLUTIONS.contains(&dpi)
        {
            return None;
        }
        match mode.dmOrientation {
            DMORIENT_LANDSCAPE => paper = (paper.1, paper.0),
            DMORIENT_PORTRAIT => (),
            _ => return None,
        }
        let bits = match mode.dmColor {
            DMCOLOR_COLOR => 24,
            DMCOLOR_MONOCHROME => 1,
            _ => return None,
        };
        Some(Self {
            current: *mode,
            defaults: *defaults,
            paper_tenths: paper,
            dpi,
            bits,
        })
    }

    pub(super) fn metrics(&self) -> (i32, i32, i32, i32) {
        let (w, h) = self.paper_tenths;
        (
            gdi_muldiv(w, self.dpi.0, 254),
            gdi_muldiv(h, self.dpi.1, 254),
            (w + 5) / 10,
            (h + 5) / 10,
        )
    }

    pub(super) fn caps(&self, index: i32) -> i32 {
        let (px, py, mx, my) = self.metrics();
        match index {
            0 => 0x4000,
            2 => 2, // DT_RASPRINTER
            4 => mx,
            6 => my,
            // The guest virtual device describes the full page with no
            // unprintable margins, so PHYSICALOFFSETX/Y are zero.
            8 | 110 => px,
            10 | 111 => py,
            12 | 108 => self.bits,
            14 => 1,
            24 => {
                if self.bits == 1 {
                    2
                } else {
                    -1
                }
            }
            88 => self.dpi.0,
            90 => self.dpi.1,
            _ => 0,
        }
    }
}

// Check exactly the declared public DEVMODE prefix. The virtual device
// has no private driver extension and never reads a printer's extra bytes.
unsafe fn guest_mode(ptr: *const u8, wide: bool) -> Option<DEVMODEW> {
    let at = if wide { 68 } else { 36 };
    if !guest_buffer(ptr, at + 8, false) {
        return None;
    }
    let size = ptr.add(at).cast::<u16>().read_unaligned() as usize;
    if !guest_buffer(ptr, size, false) {
        return None;
    }
    let input = if wide {
        if size > std::mem::size_of::<DEVMODEW>() || !is_valid_devmode_w(ptr.cast(), size) {
            return None;
        }
        read_devmode_w_unaligned(ptr.cast())?
    } else {
        if size > std::mem::size_of::<DEVMODEA>() || !is_valid_devmode_a(ptr.cast(), size) {
            return None;
        }
        devmode_a_to_w(&read_devmode_a_unaligned(ptr.cast())?)
    };
    if input.dmFields & DM_PAPERSIZE != 0
        && !SUPPORTED_PAPERS
            .iter()
            .any(|paper| paper.id == input.dmPaperSize)
        && input.dmFields & (DM_PAPERWIDTH | DM_PAPERLENGTH) != (DM_PAPERWIDTH | DM_PAPERLENGTH)
    {
        return None;
    }
    Some(input)
}

fn configured_mode(driver: &str, device: &str, port: &str) -> Option<DEVMODEW> {
    let state = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let printer = state.find_printer(device)?;
    if printer.port_name.starts_with("CUPS:")
        || (!port.is_empty() && !printer.port_name.eq_ignore_ascii_case(port))
    {
        return None;
    }
    let registered = state
        .drivers
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(&printer.driver_name))?;
    // DEVNAMES stores the driver filename without its path or extension.
    let file = registered.driver_path.rsplit(['\\', '/']).next()?;
    let stem = file.rsplit_once('.').map_or(file, |(base, _)| base);
    if !driver.is_empty()
        && !stem.eq_ignore_ascii_case(driver)
        && !driver.eq_ignore_ascii_case("WINSPOOL")
        && !registered.name.eq_ignore_ascii_case(driver)
        && !registered.driver_path.eq_ignore_ascii_case(driver)
    {
        return None;
    }
    Some(printer.devmode)
}

pub(super) unsafe fn create_device_context(
    driver: *const u8,
    device: *const u8,
    output: *const u8,
    mode: *const u8,
    wide: bool,
    information_only: bool,
) -> usize {
    let (Some(drv), Some(name)) = (
        dc_ext::context_name(driver, wide),
        dc_ext::context_name(device, wide),
    ) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if name.is_empty()
        || [&drv, &name].iter().any(|s| {
            s.eq_ignore_ascii_case("DISPLAY")
                || s.get(..11)
                    .is_some_and(|p| p.eq_ignore_ascii_case(r"\\.\DISPLAY"))
        })
    {
        return dc_ext::create_display_dc(driver, device, wide, information_only);
    }
    let Some(port) = dc_ext::context_name(output, wide) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(mut merged) = configured_mode(&drv, &name, &port) else {
        log::debug!("CreateIC: no matching guest virtual printer, driver or port");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    };
    let defaults = merged;
    if !mode.is_null() {
        let Some(input) = guest_mode(mode, wide) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        merge_devmode_w(&mut merged, &input);
    }
    let Some(info) = Info::from_mode(&merged, &defaults) else {
        log::debug!(
            "CreateIC: unsupported guest printer paper, orientation, resolution, scale or color"
        );
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    };
    let mut dc = DcData::new(0);
    dc.bitmap = 0;
    dc.printer = Some(Arc::new(info));
    dc.info_dc = information_only;
    if !information_only {
        dc.print_queue = Some(Arc::new(crate::strings::to_wide_z(&name)));
    }
    let hdc = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(hdc, Obj::Dc(dc));
    hdc
}

unsafe fn reset(hdc: usize, mode: *const u8, wide: bool) -> usize {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if dc.meta.is_some() && print::current(dc).is_none_or(|job| job.in_page()) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(info) = dc.printer.as_ref() else {
        log::debug!("ResetDC: requires a configured guest printer information context");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    };
    let mut next = info.defaults;
    if !mode.is_null() {
        let Some(input) = guest_mode(mode, wide) else {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let name = read_wide_fixed(&input.dmDeviceName);
        if !name.is_empty()
            && !name.eq_ignore_ascii_case(&read_wide_fixed(&info.defaults.dmDeviceName))
        {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        next = info.current;
        merge_devmode_w(&mut next, &input);
    }
    let Some(replacement) = Info::from_mode(&next, &info.defaults) else {
        log::debug!("ResetDC: unsupported guest printer settings");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    };
    dc.printer = Some(Arc::new(replacement));
    dc.state = DcState {
        bitmap: 0,
        ..DcState::default()
    };
    dc.saved.clear();
    print::reset_mode(dc);
    hdc
}

pub unsafe extern "win64" fn ResetDCA(hdc: usize, mode: *const u8) -> usize {
    reset(hdc, mode, false)
}

pub unsafe extern "win64" fn ResetDCW(hdc: usize, mode: *const u8) -> usize {
    reset(hdc, mode, true)
}

fn name_units(src: &[u8]) -> Option<Vec<u16>> {
    use crate::kernel32::string::{decode_cp_to_utf16_strict, resolve_cp};
    let end = src.iter().position(|&v| v == 0).unwrap_or(src.len());
    decode_cp_to_utf16_strict(resolve_cp(0), &src[..end], false).ok()
}

// DEVMODEA and DEVMODEW have two fixed strings that widen independently.
// Preserve the advertised prefix and opaque driver payload byte-for-byte
// around them, following Wine 12.0-rc2 dlls/gdi32/dc.c GdiConvertToDevmodeW.
pub unsafe extern "win64" fn GdiConvertToDevmodeW(input: *const u8) -> *mut u8 {
    use std::mem::{offset_of, size_of};
    use std::ptr::null_mut;
    const MIN: usize = offset_of!(DEVMODEA, dmFields);
    const FORM: usize = offset_of!(DEVMODEA, dmFormName);
    const AFTER: usize = offset_of!(DEVMODEA, dmLogPixels);
    const FORM_W: usize = offset_of!(DEVMODEW, dmFormName);
    const AFTER_W: usize = offset_of!(DEVMODEW, dmLogPixels);
    if !guest_buffer(input, MIN, false) {
        return null_mut();
    }
    let size = (input.add(36).cast::<u16>().read_unaligned() as usize).min(size_of::<DEVMODEA>());
    let extra = input.add(38).cast::<u16>().read_unaligned() as usize;
    if size < MIN || !guest_buffer(input, size + extra, false) {
        return null_mut();
    }
    let size_w = size + CCHDEVICENAME + if size >= AFTER { CCHFORMNAME } else { 0 };
    let mut src = vec![0u8; size + extra];
    std::ptr::copy_nonoverlapping(input, src.as_mut_ptr(), src.len());
    let Some(device) = name_units(&src[..CCHDEVICENAME]) else {
        return null_mut();
    };
    let form = if size >= AFTER
        && src.as_ptr().add(MIN).cast::<u32>().read_unaligned() & DM_FORMNAME != 0
    {
        let Some(form) = name_units(&src[FORM..AFTER]) else {
            return null_mut();
        };
        form
    } else {
        Vec::new()
    };
    let output = crate::heap::alloc(size_w + extra, true).cast::<u8>();
    if output.is_null() {
        return output;
    }
    for (i, &u) in device.iter().take(CCHDEVICENAME).enumerate() {
        output.cast::<u16>().add(i).write_unaligned(u);
    }
    let end = if size >= AFTER { FORM } else { size };
    std::ptr::copy_nonoverlapping(
        src.as_ptr().add(CCHDEVICENAME),
        output.add(64),
        end - CCHDEVICENAME,
    );
    if size >= AFTER {
        for (i, &u) in form.iter().take(CCHFORMNAME).enumerate() {
            output.add(FORM_W).cast::<u16>().add(i).write_unaligned(u);
        }
        std::ptr::copy_nonoverlapping(src.as_ptr().add(AFTER), output.add(AFTER_W), size - AFTER);
    }
    std::ptr::copy_nonoverlapping(src.as_ptr().add(size), output.add(size_w), extra);
    output.add(68).cast::<u16>().write_unaligned(size_w as u16);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn printer_reset_is_transactional_and_clears_saved_mapping() {
        use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;
        unsafe {
            let device = DEFAULT_PRINTER_NAME
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
            let base = default_devmode_w(DEFAULT_PRINTER_NAME);
            let dc = CreateICW(
                null(),
                device.as_ptr(),
                null(),
                (&base as *const DEVMODEW).cast(),
            );
            assert_ne!(dc, 0);
            SetMapMode(dc, MM_LOMETRIC);
            assert_eq!(SaveDC(dc), 1);
            let mut input = base;
            input.dmYResolution = 55;
            assert_eq!(ResetDCW(dc, (&input as *const DEVMODEW).cast()), 0);
            assert_eq!(GetMapMode(dc), MM_LOMETRIC);
            assert_eq!(GetDeviceCaps(dc, 90), 600);
            input = base;
            input.dmOrientation = DMORIENT_LANDSCAPE;
            let a = devmode_w_to_a(&input);
            assert_eq!(ResetDCA(dc, (&a as *const DEVMODEA).cast()), dc);
            assert_eq!(GetMapMode(dc), MM_TEXT);
            assert_eq!(GetDeviceCaps(dc, 8), 6600);
            assert_eq!(RestoreDC(dc, -1), FALSE);
            assert_eq!(ResetDCW(dc, null()), dc);
            assert_eq!(GetDeviceCaps(dc, 2), 2);
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), 0);
            assert_eq!(DeleteDC(dc), TRUE);
            let memory = CreateCompatibleDC(0);
            assert_eq!(ResetDCW(memory, null()), 0);
            assert_eq!(DeleteDC(memory), TRUE);
        }
    }

    #[test]
    fn devmode_conversion_honors_prefix_driver_payload_and_unaligned_fields() {
        unsafe {
            let mut src = [0u8; 161];
            let p = src.as_mut_ptr().add(1);
            let mut dm = devmode_w_to_a(&default_devmode_w("Printer"));
            dm.dmDriverExtra = 4;
            dm.dmPanningHeight = 0x12345678;
            p.cast::<DEVMODEA>().write_unaligned(dm);
            p.add(156).cast::<u32>().write_unaligned(0xabcdef44);
            let output = GdiConvertToDevmodeW(p);
            assert!(!output.is_null());
            let converted = output.cast::<DEVMODEW>().read_unaligned();
            assert_eq!(read_wide_fixed(&converted.dmDeviceName), "Printer");
            assert_eq!(read_wide_fixed(&converted.dmFormName), "Letter");
            assert_eq!(converted.dmSize, 220);
            assert_eq!(converted.dmDriverExtra, 4);
            assert_eq!(converted.dmPanningHeight, 0x12345678);
            assert_eq!(output.add(220).cast::<u32>().read_unaligned(), 0xabcdef44);
            crate::heap::free(output.cast());
            p.add(38).cast::<u16>().write_unaligned(0);
            for (prefix, wide) in [(40, 72), (44, 76), (102, 166), (132, 196), (1024, 220)] {
                p.add(36).cast::<u16>().write_unaligned(prefix);
                let output = GdiConvertToDevmodeW(p);
                assert!(!output.is_null());
                assert_eq!(output.add(68).cast::<u16>().read_unaligned(), wide);
                crate::heap::free(output.cast());
            }
            p.add(36).cast::<u16>().write_unaligned(39);
            crate::teb::set_last_error(0xdeadbeef);
            assert!(GdiConvertToDevmodeW(p).is_null());
            assert_eq!(crate::teb::last_error(), 0xdeadbeef);
            assert!(GdiConvertToDevmodeW(null()).is_null());
        }
    }

    #[test]
    fn guest_printer_context_is_nondrawing_and_tracks_merged_paper_and_dpi() {
        use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;
        unsafe {
            let driver_stem = {
                let state = spooler().lock().unwrap_or_else(|e| e.into_inner());
                let printer = state.find_printer(DEFAULT_PRINTER_NAME).unwrap();
                let record = state
                    .drivers
                    .iter()
                    .find(|d| d.name == printer.driver_name)
                    .unwrap();
                let file = record.driver_path.rsplit(['\\', '/']).next().unwrap();
                file.rsplit_once('.').unwrap().0.to_owned()
            };
            assert!(configured_mode(&driver_stem, DEFAULT_PRINTER_NAME, "").is_some());
            assert!(configured_mode("not-this-printer-driver", DEFAULT_PRINTER_NAME, "").is_none());
            let mode = default_devmode_w(DEFAULT_PRINTER_NAME);
            let device = DEFAULT_PRINTER_NAME
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
            let driver = "WINSPOOL".encode_utf16().chain([0]).collect::<Vec<_>>();
            let mut landscape = mode;
            landscape.dmOrientation = DMORIENT_LANDSCAPE;
            let mut buf = vec![0u8; std::mem::size_of::<DEVMODEW>() + 1];
            let ptr = buf.as_mut_ptr().add(1);
            ptr.cast::<DEVMODEW>().write_unaligned(landscape);
            let dc = CreateICW(driver.as_ptr(), device.as_ptr(), null(), ptr);
            assert_ne!(dc, 0);
            assert_eq!(GetObjectType(dc), OBJ_DC);
            assert_eq!(display_dc_source(dc), None);
            assert_eq!(GetDeviceCaps(dc, 2), 2);
            assert_eq!((GetDeviceCaps(dc, 8), GetDeviceCaps(dc, 10)), (6600, 5100));
            assert_eq!((GetDeviceCaps(dc, 88), GetDeviceCaps(dc, 90)), (600, 600));
            assert_eq!(GetDeviceCaps(dc, 110), 6600);
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), 0);
            let bm = CreateCompatibleBitmap(0, 2, 2);
            assert_eq!(SelectObject(dc, bm), 0);
            assert_eq!(SetPixel(dc, 0, 0, 0xff), CLR_INVALID);
            assert_eq!(PatBlt(dc, 0, 0, 2, 2, PATCOPY), FALSE);
            assert_eq!(Rectangle(dc, 0, 0, 1, 1), FALSE);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(DeleteDC(dc), FALSE);
            ptr.add(68).cast::<u16>().write_unaligned(4);
            assert_eq!(CreateICW(driver.as_ptr(), device.as_ptr(), null(), ptr), 0);
            let mut ansi = devmode_w_to_a(&mode);
            ansi.dmPrintQuality = 300;
            ansi.dmYResolution = 300;
            let mut printer = DEFAULT_PRINTER_NAME.as_bytes().to_owned();
            printer.push(0);
            let ic = CreateICA(
                null(),
                printer.as_ptr().cast(),
                null(),
                (&ansi as *const DEVMODEA).cast(),
            );
            assert_ne!(ic, 0);
            assert_eq!((GetDeviceCaps(ic, 8), GetDeviceCaps(ic, 10)), (2550, 3300));
            assert_eq!(DeleteDC(ic), TRUE);
            ansi.dmPrintQuality = 2;
            assert_eq!(
                CreateICA(
                    null(),
                    printer.as_ptr().cast(),
                    null(),
                    (&ansi as *const DEVMODEA).cast()
                ),
                0
            );
            assert_eq!(
                CreateICA(
                    b"WINSPOOL\0".as_ptr().cast(),
                    b"missing-queue\0".as_ptr().cast(),
                    null(),
                    null()
                ),
                0
            );
            // A full DC for the same virtual queue accepts GDI print jobs.
            let dc = CreateDCW(driver.as_ptr(), device.as_ptr(), null(), null());
            assert_ne!(dc, 0);
            assert_eq!(GetDeviceCaps(dc, 2), 2);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
