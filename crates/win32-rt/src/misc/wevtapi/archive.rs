//! winevt.h EvtArchiveExportedLog. The local exporter writes UTF-8 XML,
//! not EVTX. Use the same RenderingInfo as EvtFormatMessage for en-US.
use super::*;
use crate::kernel32::{file, string::GetThreadLocale, threads::CloseHandle};
use std::ptr::null_mut;

const MAX_LOG: usize = 16 * 1024 * 1024;

pub(super) fn export_xml(records: &[EvtRecord], render: bool) -> String {
    let mut out = String::from("<Events>\n");
    for rec in records {
        let event = if render {
            format::format_event_xml(rec, Some(&rec.message))
        } else {
            rec.to_xml()
        };
        out.push_str(&event);
        out.push('\n');
    }
    out.push_str("</Events>\n");
    out
}

fn localize(input: &[u8], channels: &HashMap<String, Vec<EvtRecord>>) -> Result<String, u32> {
    // Require a byte-exact exported channel before changing the file. Do
    // not reconstruct missing records from a different channel or assume
    // that arbitrary XML contains our local publisher's strings.
    for records in channels.values() {
        if input == export_xml(records, false).as_bytes() {
            return Ok(export_xml(records, true));
        }
        let rendered = export_xml(records, true);
        if input == rendered.as_bytes() {
            return Ok(rendered);
        }
    }
    if input == export_xml(&[], false).as_bytes() {
        return Ok(export_xml(&[], true));
    }
    Err(ERROR_INVALID_DATA)
}

unsafe fn replace_contents(handle: HANDLE, bytes: &[u8]) -> Result<(), u32> {
    let mut written = 0;
    if file::SetFilePointerEx(handle, 0, null_mut(), 0) == 0
        || file::WriteFile(
            handle,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut written,
            null_mut(),
        ) == 0
    {
        return Err(crate::teb::last_error());
    }
    if written as usize != bytes.len() {
        return Err(29); // ERROR_WRITE_FAULT
    }
    if file::SetEndOfFile(handle) == 0 {
        return Err(crate::teb::last_error());
    }
    Ok(())
}

unsafe fn archive(handle: HANDLE) -> Result<(), u32> {
    let mut size = 0;
    if file::GetFileType(handle) != 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if file::GetFileSizeEx(handle, &mut size) == 0 {
        return Err(crate::teb::last_error());
    }
    if !(1..=MAX_LOG as i64).contains(&size) {
        return Err(ERROR_INVALID_DATA);
    }
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0;
    if file::ReadFile(
        handle,
        bytes.as_mut_ptr().cast(),
        size as u32,
        &mut read,
        null_mut(),
    ) == 0
    {
        return Err(crate::teb::last_error());
    }
    if read as i64 != size {
        return Err(ERROR_INVALID_DATA);
    }
    let rendered = {
        let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        localize(&bytes, &st.events)?
    };
    if rendered.len() > MAX_LOG {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if bytes != rendered.as_bytes() {
        if let Err(error) = replace_contents(handle, rendered.as_bytes()) {
            let _ = replace_contents(handle, &bytes);
            return Err(error);
        }
    }
    Ok(())
}

unsafe fn run(session: HANDLE, path: LPCWSTR, locale: u32, flags: u32) -> Result<(), u32> {
    if path.is_null() || flags != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !session.is_null() {
        validate_session(
            &evt_state().lock().unwrap_or_else(|e| e.into_inner()),
            session,
        )?;
        return Err(ERROR_NOT_SUPPORTED);
    }
    let locale = if locale == 0 {
        GetThreadLocale()
    } else {
        locale
    };
    if locale != 0x409 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let raw =
        crate::ntdll::nul_terminated::<2>(path as usize, 65536).ok_or(ERROR_INVALID_PARAMETER)?;
    let name = String::from_utf16(
        &raw.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    )
    .map_err(|_| ERROR_INVALID_PARAMETER)?;
    if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || name.as_bytes().get(1..3) != Some(b":\\")
        || crate::path::device_name(&name).is_some()
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = to_wide_z(&name);
    // One exclusive, existing guest handle across validation and write.
    let handle = file::CreateFileW(name.as_ptr(), 0xc000_0000, 0, null_mut(), 3, 0, null_mut());
    if handle == INVALID_HANDLE_VALUE {
        return Err(crate::teb::last_error());
    }
    let result = archive(handle);
    CloseHandle(handle);
    result
}

pub unsafe extern "win64" fn EvtArchiveExportedLog(
    session: HANDLE,
    path: LPCWSTR,
    locale: u32,
    flags: u32,
) -> BOOL {
    match run(session, path, locale, flags) {
        Ok(()) => TRUE,
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendering_preserves_payload_and_rejects_foreign_records() {
        let rec = EvtRecord::new("Local", "A'B", 11, 4, "<ready> & waiting");
        let records = vec![rec];
        let xml = export_xml(&records, false);
        let channels = HashMap::from([("local".into(), records)]);
        let result = localize(xml.as_bytes(), &channels).unwrap();
        assert!(result.contains("Name='A&apos;B'"));
        assert!(result.contains("<Data>&lt;ready&gt; &amp; waiting</Data>"));
        assert!(result.contains("<Message>&lt;ready&gt; &amp; waiting</Message>"));
        assert_eq!(localize(result.as_bytes(), &channels).unwrap(), result);
        assert_eq!(
            localize(&xml.as_bytes()[1..], &channels),
            Err(ERROR_INVALID_DATA)
        );
    }
}
