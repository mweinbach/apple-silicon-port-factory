//! Printer folder and queue commands. SHInvokePrinterCommandA/W and
//! PRINTACTION_* follow the SDK shellapi.h contract. Only the guest
//! spooler's state is visible. No provider is installed or sent a test page.
use super::wine_dialog::{self as ui, read_text};
use super::wine_prompts::notice;
use crate::misc::winspool_drv::state::{spooler, JOB_STATUS_DELETED, PRINTER_ATTRIBUTE_NETWORK};
use crate::teb::set_last_error;
use crate::types::*;

const INVALID_PRINTER: DWORD = 1801;
const INVALID: DWORD = err::ERROR_INVALID_PARAMETER;
const UNSUPPORTED: DWORD = err::ERROR_NOT_SUPPORTED;

fn printers() -> String {
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.printers.is_empty() {
        return "No printers are installed.".into();
    }
    let mut rows = vec![format!("Installed printers    {}", st.printers.len())];
    for p in st.printers.iter().take(8) {
        let default = if st
            .default_printer
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&p.name))
        {
            " (default)"
        } else {
            ""
        };
        rows.push(format!(
            "{}{}    Jobs    {}",
            p.name,
            default,
            st.count_jobs_for(&p.name)
        ));
    }
    rows.join("\r\n")
}

fn sheet(action: UINT, name: &str) -> Result<(String, String), DWORD> {
    if name.is_empty() || name.contains(',') {
        return Err(INVALID_PRINTER);
    }
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let printer = st.find_printer(name).ok_or(INVALID_PRINTER)?;
    if action == 5 && printer.attributes & PRINTER_ATTRIBUTE_NETWORK == 0 {
        return Err(INVALID_PRINTER);
    }
    let title = printer.name.clone();
    let jobs = st.count_jobs_for(&title);
    let text=match action {
        0|5 => {
            let mut rows=vec![format!("Print queue    {jobs} jobs")];
            for job in st.jobs.iter().filter(|j|j.printer_name.eq_ignore_ascii_case(&title) && j.status & JOB_STATUS_DELETED==0).take(8) {
                rows.push(format!("{}    {}    {} of {} pages", job.id,job.document,job.pages_printed,job.total_pages));
            }
            rows.join("\r\n")
        }
        1 => format!("Printer    {title}\r\nDriver    {}\r\nPort    {}\r\nStatus    {:#010x}\r\nJobs    {jobs}",
            printer.driver_name,printer.port_name,printer.status),
        6 => {
            let settings=&printer.devmode;
            format!("Printing defaults\r\nPaper size    {}\r\nOrientation    {}\r\nCopies    {}\r\nColor    {}\r\nDuplex    {}",
                settings.dmPaperSize,settings.dmOrientation,settings.dmCopies,settings.dmColor,settings.dmDuplex)
        }
        _=>return Err(UNSUPPORTED),
    };
    Ok((title, text))
}

unsafe fn command(
    owner: HWND,
    action: UINT,
    first: *const u8,
    second: *const u8,
    modal: BOOL,
    wide: bool,
) -> Result<BOOL, DWORD> {
    if !ui::valid_owner(owner) {
        return Ok(FALSE);
    }
    if action > 7 || first.is_null() {
        return Err(INVALID);
    }
    let name = read_text(first, wide, 1024)?;
    if name.trim().is_empty() {
        return Err(INVALID_PRINTER);
    }
    if action == 1 && !second.is_null() {
        if second as usize <= 0xffff {
            return Err(UNSUPPORTED);
        }
        let page = read_text(second, wide, 260)?;
        if !page.eq_ignore_ascii_case("General") {
            return Err(UNSUPPORTED);
        }
    }
    if action == 3 && second.is_null() {
        return Err(INVALID);
    }
    if matches!(action, 2 | 3 | 4 | 7) || modal == FALSE {
        return Err(UNSUPPORTED);
    }
    let (title, message) = sheet(action, &name)?;
    Ok(notice(owner, &title, &message, 0) as BOOL)
}

fn result(r: Result<BOOL, DWORD>) -> BOOL {
    r.unwrap_or_else(|e| {
        set_last_error(e);
        FALSE
    })
}

pub unsafe extern "win64" fn SHInvokePrinterCommandW(
    owner: HWND,
    action: UINT,
    first: LPCWSTR,
    second: LPCWSTR,
    modal: BOOL,
) -> BOOL {
    result(command(
        owner,
        action,
        first.cast(),
        second.cast(),
        modal,
        true,
    ))
}
pub unsafe extern "win64" fn SHInvokePrinterCommandA(
    owner: HWND,
    action: UINT,
    first: LPCSTR,
    second: LPCSTR,
    modal: BOOL,
) -> BOOL {
    result(command(owner, action, first, second, modal, false))
}

// The PrintersFolder argument is used by Chromium's Windows printer
// manager. Only recognize literal names. No command line is launched.
pub(super) unsafe fn help(owner: HWND, line: *const u8, wide: bool, show: u32) -> DWORD {
    if !ui::valid_owner(owner) {
        return 0;
    }
    if line.is_null() || show > 11 {
        set_last_error(INVALID);
        return 0;
    }
    let text = match read_text(line, wide, 260) {
        Ok(text) => text,
        Err(e) => {
            set_last_error(e);
            return 0;
        }
    };
    let cmd = text.trim();
    if cmd.eq_ignore_ascii_case("PrintersFolder") {
        let snapshot = printers();
        if show == 0 {
            set_last_error(UNSUPPORTED);
        } else if notice(owner, "Printers", &snapshot, 0) {
            set_last_error(0);
        }
    } else if cmd.eq_ignore_ascii_case("AddPrinter") {
        set_last_error(UNSUPPORTED);
    } else {
        set_last_error(INVALID);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::ptr::null;
    #[test]
    fn printer_folder_and_properties_read_the_live_guest_spooler() {
        let name = "Microsoft Print to PDF";
        assert!(printers().contains(name));
        assert!(sheet(0, name).unwrap().1.contains("Print queue"));
        assert!(sheet(1, name).unwrap().1.contains("Driver"));
        assert!(sheet(6, name).unwrap().1.contains("Copies"));
        assert_eq!(sheet(5, name), Err(INVALID_PRINTER));
        unsafe {
            let absent = to_wide_z("no such guest printer");
            assert_eq!(
                SHInvokePrinterCommandW(NULL, 0, absent.as_ptr(), null(), TRUE),
                FALSE
            );
            assert_eq!(last_error(), INVALID_PRINTER);
            assert_eq!(
                SHInvokePrinterCommandA(
                    NULL,
                    1,
                    c"Printer".as_ptr().cast(),
                    1usize as LPCSTR,
                    TRUE
                ),
                FALSE
            );
            assert_eq!(last_error(), UNSUPPORTED);
            assert_eq!(help(NULL, c"AddPrinter".as_ptr().cast(), false, 1), 0);
            assert_eq!(last_error(), UNSUPPORTED);
            assert_eq!(
                help(NULL, c"PrintersFolder extra".as_ptr().cast(), false, 1),
                0
            );
            assert_eq!(last_error(), INVALID);
            assert_eq!(
                help(NULL, to_wide_z("PrintersFolder").as_ptr().cast(), true, 0),
                0
            );
            assert_eq!(last_error(), UNSUPPORTED);
            if !ui::interactive() {
                assert_eq!(help(NULL, c"PrintersFolder".as_ptr().cast(), false, 1), 0);
                assert_eq!(last_error(), ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
            }
        }
    }
}
