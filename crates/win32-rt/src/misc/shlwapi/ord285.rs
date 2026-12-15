//! Verified retail Windows x64 `shlwapi.dll` ordinal-only (`-noname`) export:
//! - `#383` `ZoneConfigureW`
//!
//! # Retail PE/PDB verification
//! Verified via read-only PE disassembly and exact CodeView RSDS / PDB symbol
//! matching against retail Windows x64 `shlwapi.dll`
//! (`RSDS 0B57E0479B2FE5788F4DB4301185A4571`, `shlwapi.pdb`):
//! - `#383` `ZoneConfigureW` (RVA `0x31100`):
//!   `void WINAPI ZoneConfigureW(HWND hwnd, LPCWSTR pwszUrl)`.
//!   - Loads `inetcpl.cpl` via `LoadLibraryW` and resolves
//!     `"AddInternetPropertySheetsEx"` via `GetProcAddress`.
//!   - Copies `pwszUrl` into a 2084-wchar (`0x824`, `INTERNET_MAX_URL_LENGTH`)
//!     buffer via `StringCchCopyW` (`0x03368`) and initializes a 64-byte (`0x40`)
//!     `IEPROPSHEETINFO` (`cbSize = 0x40`, `dwFlags = 0x100`, `pszUrl = szUrl`).
//!   - Initializes a 96-byte (`0x60`) `PROPSHEETHEADERW` (`dwSize = 0x60`,
//!     `dwFlags = 0x1` `PSH_PROPTITLE`, `hwndParent = hwnd`,
//!     `hInstance = g_hinst`, `pszCaption = MAKEINTRESOURCEW(0x11a)`,
//!     `nPages = 0`, `nStartPage = 0`, `phpage = rghpage[16]`).
//!   - Calls `AddInternetPropertySheetsEx(_ZoneAddPropSheetPage, &psh, 0, 0, &iepsi)`,
//!     where `_ZoneAddPropSheetPage` (RVA `0x307c0`,
//!     `?_ZoneAddPropSheetPage@@YAHPEAU_PSP@@_J@Z`) appends up to 16
//!     `HPROPSHEETPAGE` handles to `psh.phpage[psh.nPages++]` and returns
//!     `TRUE` (`1`) while `nPages < 16`, else `FALSE` (`0`).
//!   - If `psh.nPages > 0`, invokes `comctl32!PropertySheetW(&psh)`; otherwise
//!     invokes `ShellMessageBoxW(g_hinst, hwnd, MAKEINTRESOURCEW(0x11b),
//!     MAKEINTRESOURCEW(0x11c), MB_ICONHAND /* 0x10 */)`.
//!   - Unloads `inetcpl.cpl` via `FreeLibrary` before returning.
//!
//! # Withheld / unwired ordinals from this audit
//! - `#272` `SHSetThreadPoolLimits`: forwards to `SHUNIMPL.#163` on x64
//!   (failure-only `ERROR_CALL_NOT_IMPLEMENTED` / `FALSE` in XP/WS2003).
//! - `#293` `SHCancelUserWorkItems`: forwards to `SHUNIMPL.#165` on x64
//!   (failure-only `ERROR_ACCESS_DENIED` / `0xFFFFFFFF` in XP/WS2003).
//! - `#420` `SHPersistDataObject` (`CMemStream::Commit` in Wine spec): forwards
//!   to `SHUNIMPL.#241` on x64 (failure-only `E_NOTIMPL` in XP/WS2003/Vista).
//!
//! Strictly guest-local: operates only on guest memory, guest `inetcpl.cpl`
//! PE modules, and guest `comctl32` / `user32` helpers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::module;
use crate::misc::comctl32_v6;
use crate::misc::shell32::checked_units;
use crate::misc::windows_storage::GuestStringResourceStore;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HINSTANCE, HMODULE, HWND, LPCWSTR, TRUE};
use crate::user32::misc as ui;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

/// Retail `INTERNET_MAX_URL_LENGTH` (`0x824` = 2084 UTF-16 code units incl. NUL).
const INTERNET_MAX_URL_LENGTH: usize = 0x824;
/// Maximum property sheet pages accepted by `_ZoneAddPropSheetPage` (`0x10`).
const MAX_ZONE_PAGES: u32 = 16;
/// Retail `IEPROPSHEETINFO.dwFlags` passed by `ZoneConfigureW` (`0x100`).
const IEPSF_CONFIGURE_ZONES: u32 = 0x100;
/// `PSH_PROPTITLE` (`0x1`).
const PSH_PROPTITLE: u32 = 0x1;
/// Retail `PROPSHEETHEADERW.pszCaption` resource ID (`0x11a`).
const IDS_ZONE_CAPTION: usize = 0x11a;
/// Retail `ShellMessageBoxW` text resource ID when `nPages == 0` (`0x11b`).
const IDS_ZONE_NO_PAGES_TEXT: u32 = 0x11b;
/// Retail `ShellMessageBoxW` title resource ID when `nPages == 0` (`0x11c`).
const IDS_ZONE_NO_PAGES_TITLE: u32 = 0x11c;
/// `MB_ICONHAND` (`0x10`).
const MB_ICONHAND: u32 = 0x10;

const INETCPL_DLL: &str = "inetcpl.cpl";
const ADD_INTERNET_PROP_SHEETS_EX: &str = "AddInternetPropertySheetsEx";

/// Retail 64-byte (`0x40`) `IEPROPSHEETINFO` passed as argument 5 to
/// `inetcpl.cpl!AddInternetPropertySheetsEx`.
#[repr(C)]
struct IePropSheetInfo {
    cb_size: u32,
    dw_flags: u32,
    psz_url: *const u16,
    _reserved: [u8; 0x30],
}
const _: () = assert!(size_of::<IePropSheetInfo>() == 0x40);
const _: () = assert!(offset_of!(IePropSheetInfo, cb_size) == 0x00);
const _: () = assert!(offset_of!(IePropSheetInfo, dw_flags) == 0x04);
const _: () = assert!(offset_of!(IePropSheetInfo, psz_url) == 0x08);

/// Retail 96-byte (`0x60`) Win64 `PROPSHEETHEADERW`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PropSheetHeaderW {
    dw_size: u32,
    dw_flags: u32,
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    h_icon: usize,
    psz_caption: usize,
    n_pages: u32,
    _pad_pages: u32,
    n_start_page: usize,
    phpage: *mut usize,
    pfn_callback: usize,
    hbm_watermark: usize,
    hpl_watermark: usize,
    hbm_header: usize,
}
const _: () = assert!(size_of::<PropSheetHeaderW>() == 0x60);
const _: () = assert!(offset_of!(PropSheetHeaderW, dw_size) == 0x00);
const _: () = assert!(offset_of!(PropSheetHeaderW, dw_flags) == 0x04);
const _: () = assert!(offset_of!(PropSheetHeaderW, hwnd_parent) == 0x08);
const _: () = assert!(offset_of!(PropSheetHeaderW, h_instance) == 0x10);
const _: () = assert!(offset_of!(PropSheetHeaderW, psz_caption) == 0x20);
const _: () = assert!(offset_of!(PropSheetHeaderW, n_pages) == 0x28);
const _: () = assert!(offset_of!(PropSheetHeaderW, n_start_page) == 0x30);
const _: () = assert!(offset_of!(PropSheetHeaderW, phpage) == 0x38);

// The CPL can edit the exposed header or retain the callback. Keep the
// accepted handles and append position separate from the guest-visible view.
struct PageCollection {
    header: *mut PropSheetHeaderW,
    view: *mut usize,
    accepted: [usize; MAX_ZONE_PAGES as usize],
    count: usize,
}

thread_local! {
    static COLLECTING: std::cell::RefCell<Option<PageCollection>> = const { std::cell::RefCell::new(None) };
    static IN_ZONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct ZoneScope;

impl Drop for ZoneScope {
    fn drop(&mut self) {
        COLLECTING.take();
        IN_ZONE.set(false);
    }
}

/// Retail `?_ZoneAddPropSheetPage@@YAHPEAU_PSP@@_J@Z` (RVA `0x307c0`).
///
/// Appends `hpage` to `psh->phpage[psh->nPages++]` while `nPages < 16`.
unsafe extern "win64" fn zone_add_prop_sheet_page(hpage: usize, lparam: isize) -> BOOL {
    COLLECTING.with_borrow_mut(|slot| {
        let Some(pages) = slot else { return FALSE };
        if pages.header as isize != lparam || pages.count >= pages.accepted.len()
            || hpage == 0 || pages.accepted[..pages.count].contains(&hpage)
        {
            return FALSE;
        }
        pages.accepted[pages.count] = hpage;
        pages.view.add(pages.count).write_unaligned(hpage);
        pages.count += 1;
        std::ptr::addr_of_mut!((*pages.header).n_pages).write_unaligned(pages.count as u32);
        TRUE
    })
}

/// Copies up to `INTERNET_MAX_URL_LENGTH - 1` (2083) UTF-16 code units from
/// `pwsz_url` into `dst` and NUL-terminates, matching retail `StringCchCopyW`
/// (`0x03368`) while rejecting NULL and unmapped/guard-page guest pointers.
unsafe fn copy_url_checked(
    pwsz_url: LPCWSTR,
    dst: &mut [u16; INTERNET_MAX_URL_LENGTH],
) -> Result<(), u32> {
    let units = checked_units(pwsz_url, INTERNET_MAX_URL_LENGTH - 1)?;
    dst[..units.len()].copy_from_slice(&units);
    dst[units.len()] = 0;
    Ok(())
}

unsafe fn shlwapi_hinstance() -> HINSTANCE {
    if crate::try_loader().is_none() {
        return null_mut();
    }
    let saved = teb::last_error();
    let dll = to_wide_z("shlwapi.dll");
    let h = module::GetModuleHandleW(dll.as_ptr()) as HINSTANCE;
    teb::set_last_error(saved);
    h
}

trait ZoneCplHost {
    type Guard;

    unsafe fn load_cpl(&self) -> Option<Self::Guard>;

    unsafe fn invoke_add_sheets(
        &self,
        guard: &Self::Guard,
        add_page_fn: usize,
        psh: *mut PropSheetHeaderW,
        iepsi: *const IePropSheetInfo,
    ) -> bool;

    unsafe fn show_property_sheet(&self, psh: *const PropSheetHeaderW);

    unsafe fn show_no_pages_box(&self, h_instance: HINSTANCE, hwnd: HWND);
}

struct LibGuard(HMODULE);

impl Drop for LibGuard {
    fn drop(&mut self) {
        unsafe {
            module::FreeLibrary(self.0);
        }
    }
}

struct GuestZoneCplHost;

impl ZoneCplHost for GuestZoneCplHost {
    type Guard = LibGuard;

    unsafe fn load_cpl(&self) -> Option<Self::Guard> {
        let _ = crate::try_loader()?;
        let hmod = module::load_library(INETCPL_DLL, 0);
        if hmod.is_null() {
            return None;
        }
        Some(LibGuard(hmod))
    }

    unsafe fn invoke_add_sheets(
        &self,
        guard: &Self::Guard,
        add_page_fn: usize,
        psh: *mut PropSheetHeaderW,
        iepsi: *const IePropSheetInfo,
    ) -> bool {
        let Some(loader) = crate::try_loader() else {
            return false;
        };
        let Some(entry) = loader.get_proc_address(
            guard.0 as usize,
            crate::ProcName::Name(ADD_INTERNET_PROP_SHEETS_EX),
        ) else {
            return false;
        };
        if entry == 0
            || !loader.is_guest_pe_code(entry)
            || loader.module_from_address(entry) != Some(guard.0 as usize)
        {
            return false;
        }
        let original = psh.read_unaligned();
        let _ = crate::call_guest8(
            entry,
            add_page_fn as u64,
            psh as usize as u64,
            0,
            0,
            iepsi as usize as u64,
            0,
            0,
            0,
        );
        // The CPL can supply a caption, but cannot redirect the page array,
        // owner or callback. Restrict resource loads to the pinned CPL or
        // the original module. PropertySheetW snapshots textual titles.
        let proposed = psh.read_unaligned();
        if proposed.h_instance != guard.0 && proposed.h_instance != original.h_instance {
            std::ptr::addr_of_mut!((*psh).h_instance).write_unaligned(original.h_instance);
        }
        true
    }

    unsafe fn show_property_sheet(&self, psh: *const PropSheetHeaderW) {
        let mut header = psh.read_unaligned();
        // A synthetic builtin image has no string resources. Resolve its
        // guest language satellite before entering the modal loop.
        let caption = (header.h_instance == shlwapi_hinstance() && header.psz_caption == IDS_ZONE_CAPTION)
            .then(|| zone_string(IDS_ZONE_CAPTION as u32)).flatten();
        if let Some(text) = &caption {
            header.psz_caption = text.as_ptr() as usize;
        }
        if comctl32_v6::PropertySheetW((&raw const header).cast()) == -1 {
            // Validation can reject an unsupported sheet before consuming
            // its pages. Release those handles while their CPL is still live.
            let error = teb::last_error();
            for i in 0..header.n_pages as usize {
                comctl32_v6::DestroyPropertySheetPage(header.phpage.add(i).read_unaligned());
            }
            teb::set_last_error(error);
        }
    }

    unsafe fn show_no_pages_box(&self, h_instance: HINSTANCE, hwnd: HWND) {
        if h_instance.is_null() {
            teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
            return;
        }
        let Some(text) = zone_string(IDS_ZONE_NO_PAGES_TEXT) else {
            teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
            return;
        };
        let title = zone_string(IDS_ZONE_NO_PAGES_TITLE);
        let _ = ui::MessageBoxW(hwnd, text.as_ptr(), title.as_ref().map_or(null(), |s| s.as_ptr()), MB_ICONHAND);
    }
}

unsafe fn zone_string(id: u32) -> Option<Vec<u16>> {
    let strings = GuestStringResourceStore::open_for_module("shlwapi.dll", "shlwapi.dll.mui")?;
    let mut value = strings.load_string(id, 4096)?;
    value.push(0);
    Some(value)
}

unsafe fn zone_configure_impl<H: ZoneCplHost>(host: &H, hwnd: HWND, pwsz_url: LPCWSTR) {
    if IN_ZONE.replace(true) {
        teb::set_last_error(170); // ERROR_BUSY
        return;
    }
    let _scope = ZoneScope;
    let mut sz_url = [0u16; INTERNET_MAX_URL_LENGTH];
    if let Err(code) = copy_url_checked(pwsz_url, &mut sz_url) {
        teb::set_last_error(code);
        return;
    }

    let Some(guard) = host.load_cpl() else {
        return;
    };

    let iepsi = IePropSheetInfo {
        cb_size: size_of::<IePropSheetInfo>() as u32,
        dw_flags: IEPSF_CONFIGURE_ZONES,
        psz_url: sz_url.as_ptr(),
        _reserved: [0u8; 0x30],
    };

    let mut rghpage = [0usize; MAX_ZONE_PAGES as usize];
    let mut psh = PropSheetHeaderW {
        dw_size: size_of::<PropSheetHeaderW>() as u32,
        dw_flags: PSH_PROPTITLE,
        hwnd_parent: hwnd,
        h_instance: shlwapi_hinstance(),
        h_icon: 0,
        psz_caption: IDS_ZONE_CAPTION,
        n_pages: 0,
        _pad_pages: 0,
        n_start_page: 0,
        phpage: rghpage.as_mut_ptr(),
        pfn_callback: 0,
        hbm_watermark: 0,
        hpl_watermark: 0,
        hbm_header: 0,
    };

    let cb = zone_add_prop_sheet_page as *const () as usize;
    crate::register_native_va(cb as u64, cb);
    crate::debug_assert_guest_callable(cb, "shlwapi ZoneConfigureW add-page callback");

    let mut exposed = psh;
    let header = &raw mut exposed;
    COLLECTING.set(Some(PageCollection {
        header,
        view: psh.phpage,
        accepted: [0; MAX_ZONE_PAGES as usize],
        count: 0,
    }));
    let invoked = host.invoke_add_sheets(&guard, cb, header, &iepsi);
    let Some(mut pages) = COLLECTING.take() else { return };
    if invoked {
        psh.n_pages = pages.count as u32;
        psh.phpage = pages.accepted.as_mut_ptr();
        if psh.n_pages > 0 {
            psh.h_instance = exposed.h_instance;
            psh.psz_caption = exposed.psz_caption;
            host.show_property_sheet(&psh);
        } else {
            host.show_no_pages_box(psh.h_instance, hwnd);
        }
    }
    drop(guard);
}

/// `SHLWAPI` ordinal `#383` (`ZoneConfigureW`, ordinal-only `-noname`).
///
/// Verified against retail x64 `shlwapi.dll` (RVA `0x31100`).
#[allow(non_snake_case)]
pub(super) unsafe extern "win64" fn ZoneConfigureW(hwnd: HWND, pwsz_url: LPCWSTR) {
    zone_configure_impl(&GuestZoneCplHost, hwnd, pwsz_url);
}

#[cfg(test)]
mod tests {
    use crate::strings::read_wide_units_z;
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct MockState {
        load_succeeds: bool,
        export_present: bool,
        pages_to_propose: usize,
        events: Vec<&'static str>,
        got_url: String,
        got_iepsi_size: u32,
        got_iepsi_flags: u32,
        got_psh_size: u32,
        got_psh_flags: u32,
        got_hwnd: usize,
        got_caption: usize,
        add_results: Vec<BOOL>,
        sheet_pages: Vec<usize>,
        no_pages_hwnd: Option<usize>,
    }

    struct MockGuard<'a>(&'a RefCell<MockState>);

    impl Drop for MockGuard<'_> {
        fn drop(&mut self) {
            self.0.borrow_mut().events.push("free");
        }
    }

    struct MockHost<'a>(&'a RefCell<MockState>);

    impl<'a> ZoneCplHost for MockHost<'a> {
        type Guard = MockGuard<'a>;

        unsafe fn load_cpl(&self) -> Option<Self::Guard> {
            let mut st = self.0.borrow_mut();
            st.events.push("load");
            if !st.load_succeeds {
                return None;
            }
            drop(st);
            Some(MockGuard(self.0))
        }

        unsafe fn invoke_add_sheets(
            &self,
            _guard: &Self::Guard,
            add_page_fn: usize,
            psh: *mut PropSheetHeaderW,
            iepsi: *const IePropSheetInfo,
        ) -> bool {
            let mut st = self.0.borrow_mut();
            st.events.push("invoke");
            if !st.export_present {
                return false;
            }
            let info = iepsi.read_unaligned();
            let hdr = psh.read_unaligned();
            st.got_iepsi_size = info.cb_size;
            st.got_iepsi_flags = info.dw_flags;
            st.got_url = String::from_utf16_lossy(&read_wide_units_z(
                info.psz_url,
                INTERNET_MAX_URL_LENGTH,
            ));
            st.got_psh_size = hdr.dw_size;
            st.got_psh_flags = hdr.dw_flags;
            st.got_hwnd = hdr.hwnd_parent as usize;
            st.got_caption = hdr.psz_caption;
            let count = st.pages_to_propose;
            drop(st);

            let cb: unsafe extern "win64" fn(usize, isize) -> BOOL =
                std::mem::transmute(add_page_fn);
            assert_eq!(cb(0x1999, psh as isize + 1), FALSE);
            (*psh).phpage = null_mut();
            (*psh).n_pages = u32::MAX;
            let mut results = Vec::with_capacity(count);
            for i in 0..count {
                results.push(cb(0x2000 + i, psh as isize));
            }
            self.0.borrow_mut().add_results = results;
            true
        }

        unsafe fn show_property_sheet(&self, psh: *const PropSheetHeaderW) {
            let hdr = psh.read_unaligned();
            let mut pages = Vec::with_capacity(hdr.n_pages as usize);
            for i in 0..hdr.n_pages as usize {
                pages.push(hdr.phpage.add(i).read_unaligned());
            }
            let mut st = self.0.borrow_mut();
            st.events.push("sheet");
            st.sheet_pages = pages;
        }

        unsafe fn show_no_pages_box(&self, _h_instance: HINSTANCE, hwnd: HWND) {
            let mut st = self.0.borrow_mut();
            st.events.push("msgbox");
            st.no_pages_hwnd = Some(hwnd as usize);
        }
    }

    #[test]
    fn zone_configure_dispatches_unaligned_url_and_caps_pages_at_sixteen() {
        let state = RefCell::new(MockState {
            load_succeeds: true,
            export_present: true,
            pages_to_propose: 17,
            ..Default::default()
        });
        let url_wide = to_wide_z("https://example.invalid/zone?a=1");
        let mut odd_buf = vec![0x5Au8; url_wide.len() * 2 + 3];
        for (i, &u) in url_wide.iter().enumerate() {
            odd_buf[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        let hwnd = 0x1234usize as HWND;

        unsafe {
            zone_configure_impl(&MockHost(&state), hwnd, odd_buf.as_ptr().add(1).cast());
        }

        let st = state.borrow();
        assert_eq!(st.events, vec!["load", "invoke", "sheet", "free"]);
        assert_eq!(st.got_iepsi_size, 0x40);
        assert_eq!(st.got_iepsi_flags, 0x100);
        assert_eq!(st.got_url, "https://example.invalid/zone?a=1");
        assert_eq!(st.got_psh_size, 0x60);
        assert_eq!(st.got_psh_flags, PSH_PROPTITLE);
        assert_eq!(st.got_hwnd, 0x1234);
        assert_eq!(st.got_caption, IDS_ZONE_CAPTION);
        assert_eq!(st.add_results.len(), 17);
        assert!(st.add_results[..16].iter().all(|&r| r == TRUE));
        assert_eq!(st.add_results[16], FALSE);
        assert_eq!(st.sheet_pages.len(), 16);
        for (i, &h) in st.sheet_pages.iter().enumerate() {
            assert_eq!(h, 0x2000 + i);
        }
        assert_eq!(st.no_pages_hwnd, None);
    }

    #[test]
    fn zone_configure_truncates_overlong_url_to_2083_units() {
        let state = RefCell::new(MockState {
            load_succeeds: true,
            export_present: true,
            pages_to_propose: 1,
            ..Default::default()
        });
        let mut long_url = vec![b'a' as u16; 2200];
        long_url.push(b'Z' as u16);
        long_url.push(0);

        unsafe {
            zone_configure_impl(&MockHost(&state), null_mut(), long_url.as_ptr());
        }

        let st = state.borrow();
        assert_eq!(st.got_url.len(), INTERNET_MAX_URL_LENGTH - 1);
        assert!(st.got_url.bytes().all(|b| b == b'a'));
        assert_eq!(st.sheet_pages, vec![0x2000]);
    }

    #[test]
    fn zone_configure_zero_pages_uses_fallback_box_before_free() {
        let state = RefCell::new(MockState {
            load_succeeds: true,
            export_present: true,
            pages_to_propose: 0,
            ..Default::default()
        });
        let url = to_wide_z("http://intranet.local/");
        let hwnd = 0x5678usize as HWND;

        unsafe {
            zone_configure_impl(&MockHost(&state), hwnd, url.as_ptr());
        }

        let st = state.borrow();
        assert_eq!(st.events, vec!["load", "invoke", "msgbox", "free"]);
        assert_eq!(st.no_pages_hwnd, Some(0x5678));
        assert!(st.sheet_pages.is_empty());
    }

    #[test]
    fn zone_configure_handles_missing_cpl_export_and_invalid_inputs() {
        // Missing inetcpl.cpl returns cleanly.
        let missing = RefCell::new(MockState::default());
        let url = to_wide_z("https://example.invalid/");
        unsafe {
            zone_configure_impl(&MockHost(&missing), null_mut(), url.as_ptr());
        }
        assert_eq!(missing.borrow().events, vec!["load"]);

        // Missing AddInternetPropertySheetsEx still frees the CPL without showing UI.
        let no_export = RefCell::new(MockState {
            load_succeeds: true,
            export_present: false,
            ..Default::default()
        });
        unsafe {
            zone_configure_impl(&MockHost(&no_export), null_mut(), url.as_ptr());
        }
        assert_eq!(no_export.borrow().events, vec!["load", "invoke", "free"]);

        // NULL URL sets ERROR_INVALID_PARAMETER without loading inetcpl.cpl.
        let bad_url = RefCell::new(MockState {
            load_succeeds: true,
            export_present: true,
            ..Default::default()
        });
        teb::set_last_error(0);
        unsafe {
            zone_configure_impl(&MockHost(&bad_url), null_mut(), null());
        }
        assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(bad_url.borrow().events.is_empty());

        // Callback rejects NULL lParam cleanly.
        assert_eq!(unsafe { zone_add_prop_sheet_page(0x100, 0) }, FALSE);

        // Public entry point handles NULL URL without a loaded PE host.
        teb::set_last_error(0);
        unsafe {
            ZoneConfigureW(null_mut(), null());
        }
        assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}
