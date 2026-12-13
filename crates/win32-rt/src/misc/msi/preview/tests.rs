// SPDX-License-Identifier: LGPL-2.1-or-later
//! In-memory authoring database. No display server, files or installed product.

use super::*;
use crate::user32::{dialog, window};
use std::ptr::{null, null_mut};

unsafe fn sql(database: MSIHANDLE, text: &str) {
    let mut view = 0;
    assert_eq!(
        MsiDatabaseOpenViewW(database, to_wide_z(text).as_ptr(), &mut view),
        0,
        "{text}"
    );
    assert_eq!(MsiViewExecute(view, 0), 0, "{text}");
    assert_eq!(MsiCloseHandle(view), 0);
}

unsafe fn database() -> MSIHANDLE {
    let mut db = 0;
    assert_eq!(
        MsiOpenDatabaseW(to_wide_z("").as_ptr(), MSIDBOPEN_CREATE as LPCWSTR, &mut db),
        0
    );
    assert_eq!(
        MsiSetPropertyW(
            db,
            to_wide_z("Label").as_ptr(),
            to_wide_z("Preview").as_ptr()
        ),
        0
    );
    for text in [
        "CREATE TABLE Dialog (Dialog CHAR(72) NOT NULL, HCentering SHORT NOT NULL, VCentering SHORT NOT NULL, Width SHORT NOT NULL, Height SHORT NOT NULL, Attributes LONG, Title CHAR(0), Control_First CHAR(72) NOT NULL, Control_Default CHAR(72), Control_Cancel CHAR(72) PRIMARY KEY Dialog)",
        "CREATE TABLE Control (Dialog_ CHAR(72) NOT NULL, Control CHAR(72) NOT NULL, Type CHAR(20) NOT NULL, X SHORT NOT NULL, Y SHORT NOT NULL, Width SHORT NOT NULL, Height SHORT NOT NULL, Attributes LONG, Property CHAR(72), Text CHAR(0), Control_Next CHAR(72), Help CHAR(0) PRIMARY KEY Dialog_,Control)",
        "CREATE TABLE Billboard (Billboard CHAR(72) NOT NULL PRIMARY KEY Billboard)",
        "CREATE TABLE BBControl (Billboard_ CHAR(72) NOT NULL, BBControl CHAR(72) NOT NULL, Type CHAR(20) NOT NULL, X SHORT NOT NULL, Y SHORT NOT NULL, Width SHORT NOT NULL, Height SHORT NOT NULL, Attributes LONG, Text CHAR(0) PRIMARY KEY Billboard_,BBControl)",
        "INSERT INTO Dialog VALUES ('Main',50,50,200,120,7,'[Label] title','OK','OK',NULL)",
        "INSERT INTO Control VALUES ('Main','OK','PushButton',110,90,60,16,3,NULL,'Done','OK',NULL)",
        "INSERT INTO Control VALUES ('Main','Header','Text',10,10,150,15,3,NULL,'[Label] heading',NULL,NULL)",
        "INSERT INTO Control VALUES ('Main','Status','Billboard',10,32,170,40,1,NULL,NULL,NULL,NULL)",
        "INSERT INTO Billboard VALUES ('Stage')",
        "INSERT INTO BBControl VALUES ('Stage','Note','Text',6,2,100,16,3,'Stage one')",
    ] {
        sql(db, text);
    }
    db
}

fn hwnd(handle: MSIHANDLE, board: Option<&str>) -> Option<HWND> {
    let state = msi_state().lock().unwrap();
    let Some(MsiObject::Preview(session)) = state.handles.get(&handle) else {
        return None;
    };
    session.active.as_ref()?.window(board)
}

#[test]
fn model_follows_the_tab_chain_formats_properties_and_rejects_unrenderable_controls() {
    unsafe {
        let db = database();
        let database = {
            let state = msi_state().lock().unwrap();
            let MsiObject::Database(database) = &state.handles[&db] else {
                panic!()
            };
            database.clone()
        };
        let view = model(database.clone(), "Main", false).unwrap();
        assert_eq!(view.title, "Preview title");
        assert!(view.minimize);
        assert_eq!(view.items[0].id, 1);
        assert_eq!(view.items[0].caption, "Done");
        assert_eq!(view.items[1].caption, "Preview heading");
        assert_eq!(view.items[2].xywh, [10, 32, 170, 40]);
        assert_eq!(
            model(database.clone(), "Stage", true).unwrap().items[0].caption,
            "Stage one"
        );
        assert!(model(database.clone(), "Missing", false).is_none());
        sql(
            db,
            "UPDATE Control SET Control_Next='Absent' WHERE Control='OK'",
        );
        assert!(model(database.clone(), "Main", false).is_none());
        sql(
            db,
            "UPDATE Control SET Control_Next='OK' WHERE Control='OK'",
        );
        sql(
            db,
            "UPDATE Control SET Type='Custom' WHERE Control='Header'",
        );
        assert!(model(database, "Main", false).is_none());
        assert_eq!(MsiCloseHandle(db), ERROR_SUCCESS);
    }
}

#[test]
fn modeless_preview_and_billboard_own_real_headless_controls_and_close_on_the_owner_thread() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(
        !crate::macos::active(),
        "MSI authoring test must stay headless"
    );
    std::thread::spawn(|| unsafe {
        let db = database();
        let mut data = [0xcdu8; 6];
        let output = data.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(MsiEnableUIPreview(0, output), ERROR_INVALID_HANDLE);
        assert_eq!(data, [0xcd; 6]);
        assert_eq!(MsiEnableUIPreview(db, null_mut()), ERROR_INVALID_PARAMETER);
        assert_eq!(MsiEnableUIPreview(db, output), ERROR_SUCCESS);
        assert_eq!((data[0], data[5]), (0xcd, 0xcd));
        let preview = output.read_unaligned();
        assert_eq!(MsiCloseHandle(db), ERROR_SUCCESS);
        assert_eq!(MsiPreviewDialogW(db, null()), ERROR_INVALID_HANDLE);
        assert_eq!(
            MsiPreviewDialogA(preview, c"Absent".as_ptr().cast()),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiPreviewBillboardA(preview, c"Status".as_ptr().cast(), null()),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiPreviewDialogA(preview, c"Main".as_ptr().cast()),
            ERROR_SUCCESS
        );
        let dialog = hwnd(preview, None).unwrap();
        let mut text = [0u16; 64];
        assert_eq!(window::GetWindowTextW(dialog, text.as_mut_ptr(), 64), 13);
        assert_eq!(read_wide_z(text.as_ptr(), 64), "Preview title");
        assert_eq!(dialog::GetDlgItemTextW(dialog, 1, text.as_mut_ptr(), 64), 4);
        assert_eq!(read_wide_z(text.as_ptr(), 64), "Done");
        assert_eq!(
            dialog::GetDlgItemTextW(dialog, 101, text.as_mut_ptr(), 64),
            15
        );
        assert_eq!(read_wide_z(text.as_ptr(), 64), "Preview heading");

        assert_eq!(
            MsiPreviewBillboardW(preview, null(), null()),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            MsiPreviewBillboardA(preview, c"OK".as_ptr().cast(), c"Stage".as_ptr().cast()),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiPreviewBillboardW(
                preview,
                to_wide_z("Status").as_ptr(),
                to_wide_z("Stage").as_ptr()
            ),
            ERROR_SUCCESS
        );
        let board = hwnd(preview, Some("Status")).unwrap();
        assert_eq!(
            dialog::GetDlgItemTextW(board, 100, text.as_mut_ptr(), 64),
            9
        );
        assert_eq!(read_wide_z(text.as_ptr(), 64), "Stage one");
        assert_eq!(
            MsiPreviewBillboardA(preview, c"Status".as_ptr().cast(), null()),
            ERROR_SUCCESS
        );
        assert_eq!(window::IsWindow(board), FALSE);
        assert_eq!(window::IsWindow(dialog), TRUE);
        std::thread::spawn(move || {
            assert_eq!(MsiPreviewDialogW(preview, null()), ERROR_INVALID_HANDLE);
            assert_eq!(MsiCloseHandle(preview), ERROR_INVALID_HANDLE);
        })
        .join()
        .unwrap();
        assert_eq!(window::IsWindow(dialog), TRUE);
        assert_eq!(MsiPreviewDialogW(preview, null()), ERROR_SUCCESS);
        assert_eq!(window::IsWindow(dialog), FALSE);

        let name = to_wide_z("Main");
        assert_eq!(MsiPreviewDialogW(preview, name.as_ptr()), ERROR_SUCCESS);
        let external = hwnd(preview, None).unwrap();
        assert_eq!(window::DestroyWindow(external), TRUE);
        assert!(hwnd(preview, None).is_none());
        assert_eq!(MsiPreviewDialogW(preview, name.as_ptr()), ERROR_SUCCESS);
        let last = hwnd(preview, None).unwrap();
        assert_eq!(MsiCloseAllHandles(), 1);
        assert_eq!(window::IsWindow(last), FALSE);
        assert_eq!(MsiCloseHandle(preview), ERROR_INVALID_HANDLE);
    })
    .join()
    .unwrap();
}

#[test]
fn previews_are_registered_at_the_declared_wine_ordinals_with_typed_entry_points() {
    let _: unsafe extern "win64" fn(MSIHANDLE, *mut MSIHANDLE) -> u32 = MsiEnableUIPreview;
    let _: unsafe extern "win64" fn(MSIHANDLE, LPCSTR) -> u32 = MsiPreviewDialogA;
    let _: unsafe extern "win64" fn(MSIHANDLE, LPCWSTR) -> u32 = MsiPreviewDialogW;
    let _: unsafe extern "win64" fn(MSIHANDLE, LPCSTR, LPCSTR) -> u32 = MsiPreviewBillboardA;
    let _: unsafe extern "win64" fn(MSIHANDLE, LPCWSTR, LPCWSTR) -> u32 = MsiPreviewBillboardW;
    for (slot, name) in [
        (35, "MsiEnableUIPreview"),
        (97, "MsiPreviewBillboardA"),
        (98, "MsiPreviewBillboardW"),
        (99, "MsiPreviewDialogA"),
        (100, "MsiPreviewDialogW"),
    ] {
        assert!(ORDINALS.contains(&(slot, name)));
        let address = crate::lookup("msi.dll", name).unwrap();
        assert_eq!(crate::lookup_ordinal("msi.dll", slot), Some(address));
    }
}
