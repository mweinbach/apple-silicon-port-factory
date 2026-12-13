//! Noninteractive printer and paper defaults adapted from Wine 12.0-rc2.
//! dlls/comdlg32/printdlg.c — Copyright 1994 Martin Ayotte, 1996 Albrecht
//! Kleine, 1999 Klaas van Gend, 2000 Huw D M Davies, 2010 Vitaly Perov.
//! dlls/comdlg32/tests/printdlg.c — Copyright 2006–2007 Detlef Riekenberg,
//! 2013 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! PD_RETURNDEFAULT and PSD_RETURNDEFAULT are queries. Read the configured
//! guest queue and driver together, then release the spooler lock before
//! entering any heap, GDI or locale API. Never start a job or change settings.

use crate::kernel32::{memory, string as nls};
use crate::misc::{
    gdi32,
    shell32::accessible,
    winspool_drv::{devmode, state},
};
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::window;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

const CDERR_DIALOGFAILURE: u32 = 0xffff;
const CDERR_STRUCTSIZE: u32 = 1;
const CDERR_INITIALIZATION: u32 = 2;
const CDERR_MEMALLOCFAILURE: u32 = 9;
const CDERR_MEMLOCKFAILURE: u32 = 10;
const CDERR_NOHOOK: u32 = 11;
const PDERR_RETDEFFAILURE: u32 = 0x1003;
const PDERR_NODEFAULTPRN: u32 = 0x1008;
const PDERR_CREATEICFAILURE: u32 = 0x100a;
const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;

const PD_NOPAGENUMS: u32 = 0x8;
const PD_RETURNDC: u32 = 0x100;
const PD_RETURNIC: u32 = 0x200;
const PD_RETURNDEFAULT: u32 = 0x400;
const PD_ENABLEPRINTHOOK: u32 = 0x1000;
const PD_ENABLESETUPHOOK: u32 = 0x2000;
const START_PAGE_GENERAL: u32 = u32::MAX;

const PSD_INTHOUSANDTHSOFINCHES: u32 = 4;
const PSD_INHUNDREDTHSOFMILLIMETERS: u32 = 8;
const PSD_RETURNDEFAULT: u32 = 0x400;
const PSD_ENABLEPAGESETUPHOOK: u32 = 0x2000;
const PSD_ENABLEPAGEPAINTHOOK: u32 = 0x40000;

#[repr(C)]
#[derive(Copy, Clone)]
struct Header {
    size: u32,
    owner: HWND,
    mode: HANDLE,
    names: HANDLE,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Print {
    header: Header,
    dc: usize,
    flags: u32,
    from_page: u16,
    to_page: u16,
    min_page: u16,
    max_page: u16,
    copies: u16,
    instance: HINSTANCE,
    data: isize,
    print_hook: usize,
    setup_hook: usize,
    print_name: usize,
    setup_name: usize,
    print_template: HANDLE,
    setup_template: HANDLE,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct PrintEx {
    header: Header,
    dc: usize,
    flags: u32,
    flags2: u32,
    exclusion: u32,
    range_count: u32,
    max_ranges: u32,
    ranges: usize,
    min_page: u32,
    max_page: u32,
    copies: u32,
    instance: HINSTANCE,
    name: usize,
    callback: usize,
    page_count: u32,
    pages: usize,
    start: u32,
    action: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct PageSetup {
    header: Header,
    flags: u32,
    paper: [i32; 2],
    min_margins: [i32; 4],
    margins: [i32; 4],
    instance: HINSTANCE,
    data: isize,
    setup_hook: usize,
    paint_hook: usize,
    name: usize,
    template: HANDLE,
}

const _: () = {
    assert!(size_of::<Header>() == 32);
    assert!(size_of::<Print>() == 120);
    assert!(size_of::<PrintEx>() == 136);
    assert!(size_of::<PageSetup>() == 128);
    assert!(size_of::<devmode::DEVMODEA>() == 156);
    assert!(size_of::<devmode::DEVMODEW>() == 220);
};

unsafe fn read_request<T: Copy>(request: *mut T) -> Result<T, u32> {
    if !accessible(request.cast::<u32>(), 1, false) {
        return Err(CDERR_INITIALIZATION);
    }
    if request.cast::<u32>().read_unaligned() as usize != size_of::<T>() {
        return Err(CDERR_STRUCTSIZE);
    }
    if !accessible(request, 1, false) || !accessible(request, 1, true) {
        return Err(CDERR_INITIALIZATION);
    }
    Ok(request.read_unaligned())
}

// Hold both movable allocations privately until every requested output can
// be committed. The caller owns them after success and calls GlobalFree.
struct Block(HANDLE);

impl Block {
    unsafe fn make(size: usize, fill: impl FnOnce(*mut u8)) -> Result<Self, u32> {
        let handle = memory::GlobalAlloc(2 /* GMEM_MOVEABLE */, size);
        if handle.is_null() {
            return Err(CDERR_MEMALLOCFAILURE);
        }
        let block = Self(handle);
        let dst = memory::GlobalLock(handle);
        if dst.is_null() {
            return Err(CDERR_MEMLOCKFAILURE);
        }
        fill(dst.cast());
        memory::GlobalUnlock(handle);
        Ok(block)
    }

    fn release(mut self) -> HANDLE {
        std::mem::replace(&mut self.0, null_mut())
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                memory::GlobalFree(self.0);
            }
        }
    }
}

struct Printer {
    driver: String,
    device: String,
    port: String,
    mode: devmode::DEVMODEW,
}

impl Printer {
    fn current() -> Result<Self, u32> {
        let spool = state::spooler().lock().unwrap_or_else(|e| e.into_inner());
        let printer = spool
            .default_printer
            .as_deref()
            .and_then(|name| spool.find_printer(name))
            .ok_or(PDERR_NODEFAULTPRN)?;
        if printer.port_name.starts_with("CUPS:") {
            log::warn!("COMDLG32 printer defaults only support virtual guest queues");
            return Err(PDERR_RETDEFFAILURE);
        }
        let driver = spool
            .drivers
            .iter()
            .find(|driver| driver.name.eq_ignore_ascii_case(&printer.driver_name))
            .ok_or(PDERR_RETDEFFAILURE)?;
        // The guest spooler stores a complete public DEVMODEW. Do not
        // synthesize bytes for a driver-specific trailer.
        if printer.devmode.dmSize as usize != size_of::<devmode::DEVMODEW>()
            || printer.devmode.dmDriverExtra != 0
        {
            log::warn!("COMDLG32 printer defaults require a complete public DEVMODE");
            return Err(PDERR_RETDEFFAILURE);
        }
        Ok(Self {
            driver: driver.driver_path.clone(),
            device: printer.name.clone(),
            port: printer.port_name.clone(),
            mode: printer.devmode,
        })
    }

    fn devnames(&self, wide: bool) -> Result<Vec<u8>, u32> {
        // DEVNAMES contains four WORDs. Offsets count characters from the
        // beginning of the structure. Microsoft documents a driver filename
        // without its extension, also asserted by Wine's todo_wine test.
        let filename = self.driver.rsplit(['\\', '/']).next().unwrap_or_default();
        let driver = filename.rsplit_once('.').map_or(filename, |(base, _)| base);
        let mut bytes = vec![0u8; 8];
        let width = if wide { 2 } else { 1 };
        for (field, name) in [driver, self.device.as_str(), self.port.as_str()]
            .into_iter()
            .enumerate()
        {
            if name.is_empty() || name.contains('\0') {
                return Err(PDERR_RETDEFFAILURE);
            }
            let offset = u16::try_from(bytes.len() / width).map_err(|_| PDERR_RETDEFFAILURE)?;
            bytes[field * 2..field * 2 + 2].copy_from_slice(&offset.to_le_bytes());
            if wide {
                bytes.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            } else {
                // The guest ANSI code page is UTF-8.
                bytes.extend_from_slice(name.as_bytes());
                bytes.push(0);
            }
        }
        bytes[6..8].copy_from_slice(&1u16.to_le_bytes()); // DN_DEFAULTPRN
        Ok(bytes)
    }

    fn paper_size(&self, metric: bool) -> Result<[i32; 2], u32> {
        let mode = self.mode;
        // Explicit form dimensions override dmPaperSize (Microsoft Learn
        // DEVMODEW). Otherwise use Winspool's DC_PAPERS and DC_PAPERSIZE.
        let both = devmode::DM_PAPERLENGTH | devmode::DM_PAPERWIDTH;
        let mut paper = if mode.dmFields & both == both {
            if mode.dmPaperWidth <= 0 || mode.dmPaperLength <= 0 {
                return Err(PDERR_RETDEFFAILURE);
            }
            [i32::from(mode.dmPaperWidth), i32::from(mode.dmPaperLength)]
        } else if mode.dmFields & devmode::DM_PAPERSIZE != 0 {
            let form = devmode::SUPPORTED_PAPERS
                .iter()
                .find(|p| p.id == mode.dmPaperSize)
                .ok_or(PDERR_RETDEFFAILURE)?;
            [form.width_tenth_mm, form.height_tenth_mm]
        } else {
            return Err(PDERR_RETDEFFAILURE);
        };
        if mode.dmFields & devmode::DM_ORIENTATION != 0
            && mode.dmOrientation == devmode::DMORIENT_LANDSCAPE
        {
            paper.swap(0, 1);
        }
        // Wine truncates tenths of mm converted to thousandths of inches.
        Ok(paper.map(|n| if metric { n * 10 } else { n * 1000 / 254 }))
    }

    unsafe fn information_context(&self) -> Result<usize, u32> {
        const TECHNOLOGY: i32 = 2;
        const DT_RASPRINTER: i32 = 2;
        let dc = gdi32::CreateICW(
            to_wide_z(&self.driver).as_ptr(),
            to_wide_z(&self.device).as_ptr(),
            to_wide_z(&self.port).as_ptr(),
            (&self.mode as *const devmode::DEVMODEW).cast(),
        );
        if dc == 0 {
            log::warn!("COMDLG32 could not create a virtual printer information context");
            return Err(PDERR_CREATEICFAILURE);
        }
        if gdi32::GetDeviceCaps(dc, TECHNOLOGY) != DT_RASPRINTER {
            gdi32::DeleteDC(dc);
            return Err(PDERR_CREATEICFAILURE);
        }
        Ok(dc)
    }

    unsafe fn publish(
        &self,
        header: *mut Header,
        wide: bool,
        ic: bool,
    ) -> Result<Option<usize>, u32> {
        let data = self.devnames(wide)?;
        let names = Block::make(data.len(), |dst| {
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len())
        })?;
        let mode = if wide {
            Block::make(size_of::<devmode::DEVMODEW>(), |dst| {
                dst.cast::<devmode::DEVMODEW>().write_unaligned(self.mode);
            })?
        } else {
            let ansi = devmode::devmode_w_to_a(&self.mode);
            Block::make(size_of::<devmode::DEVMODEA>(), |dst| {
                dst.cast::<devmode::DEVMODEA>().write_unaligned(ansi);
            })?
        };
        let dc = if ic {
            Some(self.information_context()?)
        } else {
            None
        };
        addr_of_mut!((*header).mode).write_unaligned(mode.release());
        addr_of_mut!((*header).names).write_unaligned(names.release());
        Ok(dc)
    }
}

fn missing_ui(api: &str, flags: u32) -> u32 {
    log::warn!("COMDLG32 {api} interactive printer settings unavailable (flags {flags:#x})");
    CDERR_DIALOGFAILURE
}

unsafe fn print_defaults(
    api: &str,
    header: *mut Header,
    dc: *mut usize,
    flags: u32,
    wide: bool,
) -> Result<(), u32> {
    if flags & PD_RETURNDEFAULT == 0 {
        return Err(missing_ui(api, flags));
    }
    let req = header.read_unaligned();
    if !req.mode.is_null() || !req.names.is_null() {
        return Err(PDERR_RETDEFFAILURE);
    }
    let printer = Printer::current()?;
    if flags & PD_RETURNDC != 0 {
        // PD_RETURNDC wins over PD_RETURNIC. A display DC or read-only
        // information context cannot stand in for a printable device context.
        log::warn!("COMDLG32 {api} cannot return a print-job device context");
        return Err(PDERR_CREATEICFAILURE);
    }
    if let Some(ic) = printer.publish(header, wide, flags & PD_RETURNIC != 0)? {
        dc.write_unaligned(ic);
    }
    Ok(())
}

unsafe fn print(request: *mut Print, wide: bool) -> Result<(), u32> {
    let req = read_request(request)?;
    if req.flags & PD_RETURNDEFAULT == 0
        && ((req.flags & PD_ENABLEPRINTHOOK != 0 && req.print_hook == 0)
            || (req.flags & PD_ENABLESETUPHOOK != 0 && req.setup_hook == 0))
    {
        return Err(CDERR_NOHOOK);
    }
    print_defaults(
        "PrintDlg",
        addr_of_mut!((*request).header),
        addr_of_mut!((*request).dc),
        req.flags,
        wide,
    )
}

unsafe fn print_ex(request: *mut PrintEx, wide: bool) -> HRESULT {
    let Ok(req) = read_request(request) else {
        return E_INVALIDARG;
    };
    if req.header.owner != window::GetDesktopWindow() && window::IsWindow(req.header.owner) == FALSE
    {
        return E_HANDLE;
    }
    if req.start != START_PAGE_GENERAL && (req.start >= req.page_count || req.pages == 0) {
        return E_INVALIDARG;
    }
    if req.flags & PD_NOPAGENUMS == 0 && (req.max_ranges == 0 || req.ranges == 0) {
        return E_INVALIDARG;
    }
    if req.flags & PD_RETURNDEFAULT != 0
        && (!req.header.mode.is_null() || !req.header.names.is_null())
    {
        super::LAST_COMMDLG_ERR.set(PDERR_RETDEFFAILURE);
        return E_INVALIDARG;
    }
    let result = print_defaults(
        "PrintDlgEx",
        addr_of_mut!((*request).header),
        addr_of_mut!((*request).dc),
        req.flags,
        wide,
    );
    // PD_RETURNDEFAULT does not display a property sheet or set dwResultAction.
    match result {
        Ok(()) => {
            super::LAST_COMMDLG_ERR.set(0);
            S_OK
        }
        Err(error) => {
            super::LAST_COMMDLG_ERR.set(error);
            if error == CDERR_MEMALLOCFAILURE {
                E_OUTOFMEMORY
            } else {
                E_FAIL
            }
        }
    }
}

unsafe fn page_setup(request: *mut PageSetup, wide: bool) -> Result<(), u32> {
    let req = read_request(request)?;
    if (req.flags & PSD_ENABLEPAGEPAINTHOOK != 0 && req.paint_hook == 0)
        || (req.flags & PSD_ENABLEPAGESETUPHOOK != 0 && req.setup_hook == 0)
    {
        return Err(CDERR_NOHOOK);
    }
    if req.flags & PSD_RETURNDEFAULT == 0 {
        return Err(missing_ui("PageSetupDlg", req.flags));
    }
    if !req.header.mode.is_null() || !req.header.names.is_null() {
        return Err(PDERR_RETDEFFAILURE);
    }
    let mut flags = req.flags;
    if flags & (PSD_INTHOUSANDTHSOFINCHES | PSD_INHUNDREDTHSOFMILLIMETERS) == 0 {
        let mut system = 0u32;
        const LOCALE_IMEASURE: u32 = 0x0d;
        const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
        if nls::GetLocaleInfoW(
            nls::LOCALE_USER_DEFAULT,
            LOCALE_IMEASURE | LOCALE_RETURN_NUMBER,
            (&mut system as *mut u32).cast(),
            2,
        ) != 2
        {
            return Err(CDERR_INITIALIZATION);
        }
        flags |= if system == 0 {
            PSD_INHUNDREDTHSOFMILLIMETERS
        } else {
            PSD_INTHOUSANDTHSOFINCHES
        };
    }
    let printer = Printer::current()?;
    let paper = printer.paper_size(flags & PSD_INHUNDREDTHSOFMILLIMETERS != 0)?;
    let _ = printer.publish(addr_of_mut!((*request).header), wide, false)?;
    addr_of_mut!((*request).flags).write_unaligned(flags);
    addr_of_mut!((*request).paper).write_unaligned(paper);
    Ok(())
}

fn complete(result: Result<(), u32>) -> BOOL {
    super::LAST_COMMDLG_ERR.set(result.err().unwrap_or(0));
    result.is_ok() as BOOL
}

pub unsafe extern "win64" fn PrintDlgA(request: *mut u8) -> BOOL {
    complete(print(request.cast(), false))
}

pub unsafe extern "win64" fn PrintDlgW(request: *mut u8) -> BOOL {
    complete(print(request.cast(), true))
}

pub unsafe extern "win64" fn PrintDlgExA(request: *mut u8) -> HRESULT {
    print_ex(request.cast(), false)
}

pub unsafe extern "win64" fn PrintDlgExW(request: *mut u8) -> HRESULT {
    print_ex(request.cast(), true)
}

pub unsafe extern "win64" fn PageSetupDlgA(request: *mut u8) -> BOOL {
    complete(page_setup(request.cast(), false))
}

pub unsafe extern "win64" fn PageSetupDlgW(request: *mut u8) -> BOOL {
    complete(page_setup(request.cast(), true))
}

#[cfg(test)]
mod tests {
    use super::super::CommDlgExtendedError;
    use super::*;
    use crate::strings::{read_ansi_z, read_wide_z};
    use std::mem::offset_of;

    type Query = unsafe extern "win64" fn(*mut u8) -> i32;

    unsafe fn verify_handles(h: Header, wide: bool, printer: &Printer) {
        assert!(!h.names.is_null() && !h.mode.is_null());
        assert_eq!(memory::GlobalFlags(h.names) & 0xff, 0);
        assert_eq!(memory::GlobalFlags(h.mode) & 0xff, 0);
        let names = memory::GlobalLock(h.names).cast::<u8>();
        let mode = memory::GlobalLock(h.mode);
        assert!(!mode.is_null() && !names.is_null());
        let offsets = names.cast::<[u16; 4]>().read_unaligned();
        assert_eq!(offsets[0], if wide { 4 } else { 8 });
        assert!(offsets[0] < offsets[1] && offsets[1] < offsets[2]);
        assert_eq!(offsets[3], 1);
        let cap = memory::GlobalSize(h.names) / if wide { 2 } else { 1 };
        let field = |index: usize| {
            let at = offsets[index] as usize;
            assert!(at < cap);
            if wide {
                read_wide_z(names.cast::<u16>().add(at), cap - at)
            } else {
                read_ansi_z(names.add(at), cap - at)
            }
        };
        assert!(!field(0).contains(['\\', '/']));
        assert_eq!(field(1), printer.device);
        assert_eq!(field(2), printer.port);
        if wide {
            assert!(memory::GlobalSize(h.mode) >= size_of::<devmode::DEVMODEW>());
            let dm = mode.cast::<devmode::DEVMODEW>().read_unaligned();
            assert_eq!(dm.dmSize, size_of::<devmode::DEVMODEW>() as u16);
            assert_eq!(dm.dmDeviceName, printer.mode.dmDeviceName);
            assert_eq!(dm.dmFields, printer.mode.dmFields);
            assert_eq!(dm.dmPaperSize, printer.mode.dmPaperSize);
            assert_eq!(dm.dmCopies, printer.mode.dmCopies);
        } else {
            assert!(memory::GlobalSize(h.mode) >= size_of::<devmode::DEVMODEA>());
            let dm = mode.cast::<devmode::DEVMODEA>().read_unaligned();
            assert_eq!(dm.dmSize, size_of::<devmode::DEVMODEA>() as u16);
            assert_eq!(
                dm.dmDeviceName,
                devmode::devmode_w_to_a(&printer.mode).dmDeviceName
            );
            assert_eq!(dm.dmPaperSize, printer.mode.dmPaperSize);
            assert_eq!(dm.dmCopies, printer.mode.dmCopies);
        }
        assert_eq!(memory::GlobalUnlock(h.mode), FALSE);
        assert_eq!(memory::GlobalUnlock(h.names), FALSE);
        assert!(memory::GlobalFree(h.mode).is_null());
        assert!(memory::GlobalFree(h.names).is_null());
    }

    #[test]
    fn api_layout_and_failures_leave_all_handles_untouched() {
        assert_eq!(offset_of!(Print, flags), 40);
        assert_eq!(offset_of!(PrintEx, start), 128);
        assert_eq!(offset_of!(PageSetup, paper), 36);
        assert_eq!(offset_of!(PageSetup, paint_hook), 104);
        unsafe {
            for (name, call) in [
                ("PrintDlgA", PrintDlgA as Query),
                ("PrintDlgW", PrintDlgW),
                ("PageSetupDlgA", PageSetupDlgA),
                ("PageSetupDlgW", PageSetupDlgW),
                ("PrintDlgExA", PrintDlgExA),
                ("PrintDlgExW", PrintDlgExW),
            ] {
                let address = crate::lookup("comdlg32.dll", name).unwrap();
                assert_eq!(address, call as *const ());
                let invoke: Query = std::mem::transmute(address);
                let short = crate::heap::alloc(4, false).cast::<u32>();
                assert!(!short.is_null());
                let declared = if name.contains("Ex") {
                    size_of::<PrintEx>()
                } else if name.starts_with("Page") {
                    size_of::<PageSetup>()
                } else {
                    size_of::<Print>()
                };
                short.write_unaligned(declared as u32);
                if name.contains("Ex") {
                    assert_eq!(invoke(short.cast()), E_INVALIDARG);
                } else {
                    assert_eq!(invoke(short.cast()), FALSE);
                    assert_eq!(CommDlgExtendedError(), CDERR_INITIALIZATION);
                }
                assert!(crate::heap::free(short.cast()));
                let mut bad_size = 77u32;
                if name.contains("Ex") {
                    assert_eq!(invoke(null_mut()), E_INVALIDARG);
                    assert_eq!(invoke((&mut bad_size as *mut u32).cast()), E_INVALIDARG);
                } else {
                    assert_eq!(invoke(null_mut()), FALSE);
                    assert_eq!(CommDlgExtendedError(), CDERR_INITIALIZATION);
                    assert_eq!(invoke((&mut bad_size as *mut u32).cast()), FALSE);
                    assert_eq!(CommDlgExtendedError(), CDERR_STRUCTSIZE);
                }
            }
            let mut req: Print = std::mem::zeroed();
            req.header.size = size_of::<Print>() as u32;
            let p = (&mut req as *mut Print).cast::<u8>();
            assert_eq!(PrintDlgW(p), FALSE);
            assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
            req.flags = PD_ENABLEPRINTHOOK;
            assert_eq!(PrintDlgW(p), FALSE);
            assert_eq!(CommDlgExtendedError(), CDERR_NOHOOK);
            req.flags = PD_RETURNDEFAULT;
            req.header.names = 1usize as HANDLE;
            assert_eq!(PrintDlgW(p), FALSE);
            assert_eq!(CommDlgExtendedError(), PDERR_RETDEFFAILURE);
            assert_eq!(req.header.names as usize, 1);
            assert!(req.header.mode.is_null());
            req.header.names = null_mut();
            req.flags |= PD_RETURNDC | PD_RETURNIC;
            req.dc = 0xdead;
            assert_eq!(PrintDlgA(p), FALSE);
            assert_eq!(CommDlgExtendedError(), PDERR_CREATEICFAILURE);
            assert!(req.header.mode.is_null() && req.header.names.is_null());
            assert_eq!(req.dc, 0xdead);
            let mut page: PageSetup = std::mem::zeroed();
            page.header.size = size_of::<PageSetup>() as u32;
            let p = (&mut page as *mut PageSetup).cast::<u8>();
            assert_eq!(PageSetupDlgA(p), FALSE);
            assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
            page.flags = PSD_RETURNDEFAULT | PSD_ENABLEPAGEPAINTHOOK;
            assert_eq!(PageSetupDlgW(p), FALSE);
            assert_eq!(CommDlgExtendedError(), CDERR_NOHOOK);
            page.flags = PSD_RETURNDEFAULT;
            page.header.mode = 0x123usize as HANDLE;
            assert_eq!(PageSetupDlgW(p), FALSE);
            assert_eq!(CommDlgExtendedError(), PDERR_RETDEFFAILURE);
            assert_eq!(page.header.mode as usize, 0x123);
            assert!(page.header.names.is_null());
        }
    }

    #[test]
    fn shlwapi_private_printer_wrappers_query_the_same_queue_and_extended_error() {
        let printer = Printer::current().unwrap();
        unsafe {
            // Wine 12.0-rc2 dlls/shlwapi/ordinal.c forwards both calls directly.
            for (slot, label, call) in [
                (401, "PageSetupDlgWrapW", PageSetupDlgW as Query),
                (402, "PrintDlgWrapW", PrintDlgW),
            ] {
                assert_eq!(crate::lookup("shlwapi.dll", label), None);
                let address = crate::lookup_ordinal("shlwapi.dll", slot).unwrap();
                assert_eq!(address, call as *const ());
                let invoke: Query = std::mem::transmute(address);
                assert_eq!(invoke(null_mut()), FALSE);
                assert_eq!(CommDlgExtendedError(), CDERR_INITIALIZATION);
                let header = if slot == 401 {
                    let mut req: PageSetup = std::mem::zeroed();
                    req.header.size = size_of::<PageSetup>() as u32;
                    req.flags = PSD_RETURNDEFAULT | PSD_INHUNDREDTHSOFMILLIMETERS;
                    assert_eq!(invoke((&mut req as *mut PageSetup).cast()), TRUE);
                    assert_eq!(req.paper, printer.paper_size(true).unwrap());
                    req.header
                } else {
                    let mut req: Print = std::mem::zeroed();
                    req.header.size = size_of::<Print>() as u32;
                    req.flags = PD_RETURNDEFAULT;
                    assert_eq!(invoke((&mut req as *mut Print).cast()), TRUE);
                    assert_eq!(req.dc, 0);
                    req.header
                };
                assert_eq!(CommDlgExtendedError(), 0);
                verify_handles(header, true, &printer);
            }
        }
    }

    #[test]
    fn print_defaults_pack_live_queue_into_independent_movable_global_handles() {
        let printer = Printer::current().unwrap();
        let jobs = || {
            state::spooler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .jobs
                .len()
        };
        let before = jobs();
        unsafe {
            for (wide, call) in [(false, PrintDlgA as Query), (true, PrintDlgW)] {
                let mut bytes = [0xa5u8; size_of::<Print>() + 2];
                let ptr = bytes.as_mut_ptr().add(1).cast::<Print>();
                let mut req: Print = std::mem::zeroed();
                req.header.size = size_of::<Print>() as u32;
                req.flags = PD_RETURNDEFAULT;
                req.copies = 21;
                req.dc = 0x1234;
                ptr.write_unaligned(req);
                assert_eq!(call(ptr.cast()), TRUE);
                assert_eq!(CommDlgExtendedError(), 0);
                let out = ptr.read_unaligned();
                assert_eq!(
                    (out.flags, out.copies, out.dc),
                    (PD_RETURNDEFAULT, 21, 0x1234)
                );
                assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xa5, 0xa5));
                verify_handles(out.header, wide, &printer);
            }
        }
        assert_eq!(jobs(), before);
    }

    #[test]
    fn extended_print_validates_owner_start_and_ranges_before_returning_defaults() {
        let printer = Printer::current().unwrap();
        unsafe {
            for (wide, call) in [(false, PrintDlgExA as Query), (true, PrintDlgExW)] {
                let mut req: PrintEx = std::mem::zeroed();
                req.header.size = size_of::<PrintEx>() as u32;
                req.flags = PD_RETURNDEFAULT | PD_NOPAGENUMS;
                let p = (&mut req as *mut PrintEx).cast::<u8>();
                assert_eq!(call(p), E_HANDLE);
                req.header.owner = window::GetDesktopWindow();
                assert_eq!(call(p), E_INVALIDARG);
                req.start = START_PAGE_GENERAL;
                req.flags = PD_RETURNDEFAULT;
                assert_eq!(call(p), E_INVALIDARG);
                req.max_ranges = 1;
                assert_eq!(call(p), E_INVALIDARG);
                let mut range = [1u32, 5];
                req.ranges = range.as_mut_ptr() as usize;
                req.header.names = 123usize as HANDLE;
                assert_eq!(call(p), E_INVALIDARG);
                assert_eq!(CommDlgExtendedError(), PDERR_RETDEFFAILURE);
                req.header.names = null_mut();
                req.flags = PD_NOPAGENUMS;
                assert_eq!(call(p), E_FAIL);
                assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
                req.flags = PD_RETURNDEFAULT | if wide { 0 } else { PD_NOPAGENUMS };
                req.action = 0x1234;
                assert_eq!(call(p), S_OK);
                assert_eq!(CommDlgExtendedError(), 0);
                assert_eq!(req.action, 0x1234);
                assert_eq!(range, [1, 5]);
                verify_handles(req.header, wide, &printer);
            }
        }
    }

    #[test]
    fn print_information_context_is_a_printer_and_belongs_to_the_caller() {
        let printer = Printer::current().unwrap();
        unsafe {
            for (wide, call) in [(false, PrintDlgA as Query), (true, PrintDlgW)] {
                let mut req: Print = std::mem::zeroed();
                req.header.size = size_of::<Print>() as u32;
                req.flags = PD_RETURNDEFAULT | PD_RETURNIC;
                assert_eq!(call((&mut req as *mut Print).cast()), TRUE);
                let names = memory::GlobalLock(req.header.names);
                let mode = memory::GlobalLock(req.header.mode);
                assert!(!names.is_null() && !mode.is_null());
                let [driver, device, port, _] = names.cast::<[u16; 4]>().read_unaligned();
                let duplicate = if wide {
                    let field = |i: u16| names.cast::<u16>().add(i as usize);
                    gdi32::CreateICW(field(driver), field(device), field(port), mode.cast())
                } else {
                    let field = |i: u16| names.cast::<u8>().add(i as usize);
                    gdi32::CreateICA(field(driver), field(device), field(port), mode.cast())
                };
                memory::GlobalUnlock(req.header.mode);
                memory::GlobalUnlock(req.header.names);
                verify_handles(req.header, wide, &printer);
                assert_ne!(duplicate, 0);
                assert_ne!(duplicate, req.dc);
                assert_eq!(gdi32::GetDeviceCaps(duplicate, 2), 2);
                assert_eq!(gdi32::DeleteDC(duplicate), TRUE);
                assert_ne!(req.dc, 0);
                assert_eq!(gdi32::GetDeviceCaps(req.dc, 2), 2);
                assert_eq!(
                    gdi32::GetDeviceCaps(req.dc, 88),
                    printer.mode.dmPrintQuality as i32
                );
                assert_eq!(
                    gdi32::GetDeviceCaps(req.dc, 90),
                    printer.mode.dmYResolution as i32
                );
                assert_eq!(gdi32::DeleteDC(req.dc), TRUE);
            }
            let mut req: PrintEx = std::mem::zeroed();
            req.header.size = size_of::<PrintEx>() as u32;
            req.header.owner = window::GetDesktopWindow();
            req.start = START_PAGE_GENERAL;
            req.flags = PD_RETURNDEFAULT | PD_RETURNIC | PD_NOPAGENUMS;
            assert_eq!(PrintDlgExW((&mut req as *mut PrintEx).cast()), S_OK);
            assert_eq!(gdi32::GetDeviceCaps(req.dc, 2), 2);
            assert_eq!(gdi32::DeleteDC(req.dc), TRUE);
            verify_handles(req.header, true, &printer);
        }
    }

    #[test]
    fn page_setup_obeys_units_orientation_and_offsets_without_touching_margins() {
        let printer = Printer::current().unwrap();
        unsafe {
            for (units, wide, call) in [
                (PSD_INTHOUSANDTHSOFINCHES, false, PageSetupDlgA as Query),
                (PSD_INHUNDREDTHSOFMILLIMETERS, true, PageSetupDlgW),
                (0, true, PageSetupDlgW),
            ] {
                let mut req: PageSetup = std::mem::zeroed();
                req.header.size = size_of::<PageSetup>() as u32;
                req.flags = PSD_RETURNDEFAULT | units;
                req.margins = [12, 34, 56, 78];
                assert_eq!(call((&mut req as *mut PageSetup).cast()), TRUE);
                assert_eq!(CommDlgExtendedError(), 0);
                assert_ne!(
                    req.flags & (PSD_INTHOUSANDTHSOFINCHES | PSD_INHUNDREDTHSOFMILLIMETERS),
                    0
                );
                let metric = req.flags & PSD_INHUNDREDTHSOFMILLIMETERS != 0;
                assert_eq!(req.paper, printer.paper_size(metric).unwrap());
                assert_eq!(req.margins, [12, 34, 56, 78]);
                verify_handles(req.header, wide, &printer);
            }
        }
        let mut local = Printer {
            driver: r"C:\Spool\driver.dll".to_owned(),
            device: "印刷".to_owned(),
            port: "output:".to_owned(),
            mode: devmode::default_devmode_w("印刷"),
        };
        assert_eq!(local.paper_size(false), Ok([8500, 11000]));
        local.mode.dmFields &= !(devmode::DM_PAPERLENGTH | devmode::DM_PAPERWIDTH);
        local.mode.dmPaperSize = devmode::DMPAPER_A4;
        local.mode.dmOrientation = devmode::DMORIENT_LANDSCAPE;
        assert_eq!(local.paper_size(true), Ok([29700, 21000]));
        local.mode.dmFields |= devmode::DM_PAPERLENGTH | devmode::DM_PAPERWIDTH;
        local.mode.dmPaperLength = 1000;
        local.mode.dmPaperWidth = 2000;
        assert_eq!(local.paper_size(true), Ok([10000, 20000]));
        local.mode.dmPaperSize = 0;
        assert_eq!(local.paper_size(true), Ok([10000, 20000]));
        local.mode.dmPaperWidth = -1;
        assert_eq!(local.paper_size(true), Err(PDERR_RETDEFFAILURE));
        for wide in [false, true] {
            let names = local.devnames(wide).unwrap();
            let field = |at| u16::from_le_bytes([names[at], names[at + 1]]);
            assert_eq!(field(2) - field(0), 7);
            assert_eq!(field(4) - field(2), if wide { 3 } else { 7 });
        }
        local.driver = "x".repeat(u16::MAX as usize);
        assert_eq!(local.devnames(false), Err(PDERR_RETDEFFAILURE));
    }
}
