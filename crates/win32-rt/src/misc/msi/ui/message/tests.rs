use super::*;
use std::ptr::null_mut;

#[test]
fn rejects_reserved_messages_before_touching_the_session() {
    unsafe {
        assert_eq!(MsiProcessMessage(0, 0x0c00_0004, 0), -1);
        assert_eq!(MsiProcessMessage(0, 0x0d00_0000, 0), -1);
        assert_eq!(MsiProcessMessage(0, 0x0b00_0000, 0), -1);
        assert_eq!(
            MsiProcessMessage(0, 0x0100_0000, 0),
            ERROR_INVALID_HANDLE as i32
        );
        let rec = MsiCreateRecord(1);
        assert_eq!(MsiRecordSetInteger(rec, 1, 2), 0);
        assert_eq!(
            MsiProcessMessage(0, 0x0b00_0000, rec),
            ERROR_INVALID_HANDLE as i32
        );
        assert_eq!(MsiCloseHandle(rec), 0);
    }
}

#[test]
fn action_template_progress_and_generated_diagnostics_are_scoped_to_the_session() {
    unsafe {
        let mut h = 0;
        let db = Arc::new(Mutex::new(MsiDatabase::new(None, true)));
        let level = MsiSetInternalUI(INSTALLUILEVEL_BASIC, null_mut());
        let status = create_install_session(db, None, false, &mut h);
        MsiSetInternalUI(level, null_mut());
        assert_eq!(status, 0);
        let rec = MsiCreateRecord(3);
        assert_eq!(MsiRecordSetStringA(rec, 1, b"Install\0".as_ptr()), 0);
        assert_eq!(MsiRecordSetStringA(rec, 3, b"Copied [1]\0".as_ptr()), 0);
        assert_eq!(MsiProcessMessage(h, 0x0800_0000, rec), 1);
        for (event, ticks, flags) in [(0, 100, 1), (2, 32, 0), (3, 10, 0), (1, 3, 1)] {
            assert_eq!(MsiRecordSetInteger(rec, 1, event), 0);
            assert_eq!(MsiRecordSetInteger(rec, 2, ticks), 0);
            assert_eq!(MsiRecordSetInteger(rec, 3, flags), 0);
            assert_eq!(MsiProcessMessage(h, 0x0a00_0000, rec), 1);
        }
        assert_eq!(MsiRecordSetStringA(rec, 1, b"test.txt\0".as_ptr()), 0);
        assert_eq!(MsiProcessMessage(h, 0x0900_0000, rec), 1);
        let mut fmt = [0u8; 96];
        assert_eq!(MsiRecordGetStringA(rec, 0, fmt.as_mut_ptr(), &mut 96), 0);
        assert_eq!(read_ansi_z(fmt.as_ptr(), 96), "{{Install: }}Copied [1]");
        assert_eq!(MsiFormatRecordA(h, rec, fmt.as_mut_ptr(), &mut 96), 0);
        assert_eq!(read_ansi_z(fmt.as_ptr(), 96), "Copied test.txt");
        assert_eq!(MsiRecordSetInteger(rec, 1, 2), 0);
        assert_eq!(MsiRecordSetInteger(rec, 2, 1), 0);
        assert_eq!(MsiProcessMessage(h, 0x0b00_0000, rec), 1);
        {
            let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let MsiObject::Install(inst) = &state.handles[&h] else {
                unreachable!()
            };
            assert_eq!((inst.messages.total, inst.messages.ticks), (110, 75));
            assert!(inst.messages.cancel_enabled);
        }
        assert_eq!(MsiRecordClearData(rec), 0);
        assert_eq!(MsiRecordSetInteger(rec, 1, 2726), 0);
        assert_eq!(MsiRecordSetStringA(rec, 2, b"Missing\0".as_ptr()), 0);
        let info = prepare(h, 0x0300_0000, rec).unwrap();
        assert_eq!(
            info.debug.unwrap().text,
            "DEBUG: Error 2726:  Action not found: Missing"
        );
        assert!(info.message.text.contains("2726"));
        assert!(info.ignore_result);
        assert_eq!(MsiCloseHandle(rec), 0);
        assert_eq!(MsiCloseHandle(h), 0);
    }
}
