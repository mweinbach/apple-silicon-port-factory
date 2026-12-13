// SPDX-License-Identifier: LGPL-2.1-or-later
//! Exercise the public factory, unaligned late binding and handle lifetime.

use super::*;

type Value = [u8; 24];
fn value(tag: u16, data: u64) -> Value {
    let mut bytes = [0u8; 24];
    bytes[0..2].copy_from_slice(&tag.to_le_bytes());
    bytes[8..16].copy_from_slice(&data.to_le_bytes());
    bytes
}
fn int(n: i32) -> Value {
    value(VT_I4, n as u32 as u64)
}
fn data(v: &Value, expected: u16) -> u64 {
    assert_eq!(u16::from_le_bytes(v[0..2].try_into().unwrap()), expected);
    u64::from_le_bytes(v[8..16].try_into().unwrap())
}
struct Text(LPWSTR);
impl Text {
    fn new(text: &str) -> Self {
        let w = to_wide_z(text);
        let b = unsafe { oleaut32::SysAllocStringLen(w.as_ptr(), (w.len() - 1) as u32) };
        assert!(!b.is_null());
        Self(b)
    }
    fn arg(&self) -> Value {
        value(VT_BSTR, self.0 as u64)
    }
    fn read(&self) -> String {
        unsafe { crate::strings::read_wide_len(self.0, oleaut32::SysStringLen(self.0) as usize) }
    }
}
impl Drop for Text {
    fn drop(&mut self) {
        unsafe { oleaut32::SysFreeString(self.0) }
    }
}
fn text(v: Value) -> String {
    Text(data(&v, VT_BSTR) as LPWSTR).read()
}

#[derive(Debug)]
struct Failure {
    hr: HRESULT,
    index: u32,
    description: String,
}

struct Dispatch(Interface);
impl Drop for Dispatch {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.0);
        }
    }
}
impl Dispatch {
    unsafe fn installer() -> Self {
        let mut factory = null_mut();
        assert_eq!(
            DllGetClassObject(&CLSID_MsiInstaller, &IID_IClassFactory, &mut factory),
            S_OK
        );
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        let mut object = null_mut();
        assert_eq!(
            cf_create_instance(factory.cast(), null_mut(), &CLSID_MsiInstaller, &mut object),
            S_OK
        );
        assert_eq!(cf_lock_server(factory.cast(), FALSE), S_OK);
        ComObj::<MsiClassFactory>::release(factory.cast());
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        Self(object.cast())
    }
    fn arg(&self) -> Value {
        value(VT_DISPATCH, self.0 as u64)
    }
    unsafe fn call(
        &self,
        id: i32,
        flags: u16,
        inputs: &[Value],
        named: &[i32],
    ) -> Result<Value, Failure> {
        let mut raw = vec![0x81u8; inputs.len() * 24 + 2];
        let mut ids = vec![0x82u8; named.len() * 4 + 2];
        for (i, arg) in inputs.iter().rev().enumerate() {
            raw[1 + 24 * i..25 + 24 * i].copy_from_slice(arg);
        }
        for (i, arg) in named.iter().enumerate() {
            ids[1 + 4 * i..5 + 4 * i].copy_from_slice(&arg.to_le_bytes());
        }
        let mut layout = [0x83u8; 26];
        let params = layout.as_mut_ptr().add(1);
        params
            .cast::<*const u8>()
            .write_unaligned(raw.as_ptr().add(1));
        params
            .add(8)
            .cast::<*const u8>()
            .write_unaligned(ids.as_ptr().add(1));
        params
            .add(16)
            .cast::<u32>()
            .write_unaligned(inputs.len() as u32);
        params
            .add(20)
            .cast::<u32>()
            .write_unaligned(named.len() as u32);
        let mut output = [0x84u8; 26];
        let mut info = [0x85u8; 66];
        let mut fault = [0x86u8; 6];
        let detail = info.as_mut_ptr().add(1);
        let index = fault.as_mut_ptr().add(1).cast::<u32>();
        let hr = dispatch::invoke(
            self.0,
            id,
            &Guid::default(),
            0x409,
            flags,
            params.cast(),
            output.as_mut_ptr().add(1).cast(),
            detail.cast(),
            index,
        );
        for (bytes, expected) in [
            (&raw[..], 0x81),
            (&ids[..], 0x82),
            (&layout[..], 0x83),
            (&output[..], 0x84),
            (&info[..], 0x85),
            (&fault[..], 0x86),
        ] {
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (expected, expected));
        }
        if flags == PUT {
            assert_eq!(output, [0x84; 26]);
        }
        if hr == S_OK {
            return Ok(output[1..25].try_into().unwrap());
        }
        let description = if hr == DISP_E_EXCEPTION {
            assert_eq!(detail.cast::<u16>().read_unaligned(), 1000);
            assert_eq!(
                Text(detail.add(8).cast::<LPWSTR>().read_unaligned()).read(),
                "Msi API Error"
            );
            Text(detail.add(16).cast::<LPWSTR>().read_unaligned()).read()
        } else {
            String::new()
        };
        Err(Failure {
            hr,
            index: index.read_unaligned(),
            description,
        })
    }

    unsafe fn get(&self, id: i32, inputs: &[Value]) -> Value {
        self.call(id, GET, inputs, &[]).unwrap()
    }
    unsafe fn put(&self, id: i32, inputs: &[Value]) {
        self.call(id, PUT, inputs, &[DISPID_PROPERTYPUT]).unwrap();
    }
    unsafe fn method(&self, id: i32, inputs: &[Value]) -> Value {
        self.call(id, METHOD, inputs, &[]).unwrap()
    }
    fn take(v: Value) -> Self {
        let p = data(&v, VT_DISPATCH) as Interface;
        assert!(!p.is_null());
        Self(p)
    }
    unsafe fn database(&self) -> Self {
        Self::take(self.method(4, &[Text::new("").arg(), int(MSIDBOPEN_CREATE as i32)]))
    }
    unsafe fn open(&self, sql: &str) -> Self {
        Self::take(self.method(3, &[Text::new(sql).arg()]))
    }
}

#[test]
fn names_types_and_argument_errors_do_not_create_or_leak_handles() {
    unsafe {
        let before = msi_state().lock().unwrap().handles.len();
        let installer = Dispatch::installer();
        let mut strings = [
            to_wide_z("OpEnDatabase"),
            to_wide_z("OpenMode"),
            to_wide_z("absent"),
        ];
        let mut names = strings.each_mut().map(|s| s.as_mut_ptr());
        let mut ids = [0x23; 3];
        assert_eq!(
            dispatch::names(
                installer.0,
                &Guid::default(),
                names.as_mut_ptr(),
                3,
                0,
                ids.as_mut_ptr()
            ),
            DISP_E_UNKNOWNNAME
        );
        assert_eq!(ids, [4, 1, -1]);
        assert_eq!(
            dispatch::names(
                installer.0,
                &IID_IDispatch,
                names.as_mut_ptr(),
                1,
                0,
                ids.as_mut_ptr()
            ),
            DISP_E_UNKNOWNINTERFACE
        );
        let mut count = 9;
        assert_eq!(type_info_count(installer.0, &mut count), S_OK);
        assert_eq!(count, 0);
        let mut unknown = installer.0.cast();
        assert_eq!(type_info(installer.0, 0, 0, &mut unknown), DISP_E_BADINDEX);
        assert!(unknown.is_null());
        let hr = installer.call(1, GET, &[int(1)], &[]).unwrap_err().hr;
        assert_eq!(hr, DISP_E_MEMBERNOTFOUND);
        let hr = installer.call(1, METHOD, &[], &[]).unwrap_err().hr;
        assert_eq!(hr, DISP_E_BADPARAMCOUNT);
        let bad = installer
            .call(4, METHOD, &[value(VT_DISPATCH, 1), int(3)], &[])
            .unwrap_err();
        assert_eq!((bad.hr, bad.index), (DISP_E_TYPEMISMATCH, 1));
        let bad = installer
            .call(4, METHOD, &[Text::new("").arg(), int(-1)], &[])
            .unwrap_err();
        assert_eq!(bad.hr, DISP_E_EXCEPTION);
        assert_eq!(bad.description, "OpenDatabase,DatabasePath,OpenMode");
        let bad = installer.call(1, METHOD, &[int(3)], &[19]).unwrap_err();
        assert_eq!((bad.hr, bad.index), (DISP_E_PARAMNOTFOUND, 0));
        assert_eq!(text(installer.get(9, &[])), "5.0.19041.2");
        let n = 3i16;
        let byref = value(VT_BYREF | VT_I2, &n as *const i16 as u64);
        let record = Dispatch::take(installer.call(1, METHOD, &[byref], &[0]).unwrap());
        let mut qi = null_mut();
        assert_eq!(
            query_interface(record.0, &Kind::Record.iid(), &mut qi),
            S_OK
        );
        assert_eq!(qi, record.0.cast());
        ComObj::<Object>::release(qi.cast());
        assert_eq!(
            query_interface(record.0, &Kind::Session.iid(), &mut qi),
            E_NOINTERFACE
        );
        assert!(qi.is_null());
        drop(installer);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        assert_eq!(record.get(0, &[]), int(3));
        assert_eq!(
            record.call(2, PUT, &[int(2), int(9)], &[]).unwrap_err().hr,
            DISP_E_PARAMNOTFOUND
        );
        assert_eq!(data(&record.get(6, &[int(2)]), VT_BOOL), 0xffff);
        record.put(2, &[int(2), int(-17)]);
        assert_eq!(record.get(2, &[int(2)]), int(-17));
        let message = "é漢🍎".repeat(100);
        record.put(1, &[int(1), Text::new(&message).arg()]);
        assert_eq!(text(record.get(1, &[int(1)])), message);
        assert_eq!(record.get(5, &[int(1)]), int(400));
        record.put(1, &[int(0), Text::new("[2] [Missing]").arg()]);
        assert_eq!(text(record.method(8, &[])), "-17 [Missing]");
        record.method(7, &[]);
        assert_eq!(data(&record.get(6, &[int(1)]), VT_BOOL), 0xffff);
        drop(record);
        assert_eq!(msi_state().lock().unwrap().handles.len(), before);
        assert_eq!(DllCanUnloadNow(), S_OK);
    }
}

#[test]
fn late_bound_database_views_records_and_summary_own_independent_handles() {
    unsafe {
        let installer = Dispatch::installer();
        let db = installer.database();
        let broken = db
            .call(3, METHOD, &[Text::new("SELECT * FROM Absent").arg()], &[])
            .unwrap_err();
        assert_eq!(
            (broken.hr, broken.description.as_str()),
            (DISP_E_EXCEPTION, "OpenView,Sql")
        );
        let error = Dispatch::take(installer.method(10, &[]));
        assert_eq!(error.get(2, &[int(1)]), int(2228));
        assert_eq!(data(&installer.method(10, &[]), VT_DISPATCH), 0);
        let create =
            db.open("CREATE TABLE Product (Id SHORT NOT NULL, Label CHAR(16) PRIMARY KEY Id)");
        create.method(1, &[]);
        let keys = Dispatch::take(db.get(5, &[Text::new("Product").arg()]));
        assert_eq!(text(keys.get(1, &[int(0)])), "Product");
        assert_eq!(text(keys.get(1, &[int(1)])), "Id");
        let record = Dispatch::take(installer.method(1, &[int(2)]));
        record.put(2, &[int(1), int(7)]);
        record.put(1, &[int(2), Text::new("first").arg()]);
        let insert = db.open("INSERT INTO Product VALUES (?,?)");
        assert_eq!(
            insert.call(1, METHOD, &[db.arg()], &[]).unwrap_err().hr,
            DISP_E_TYPEMISMATCH
        );
        insert.method(1, &[record.arg()]);
        assert_eq!(
            insert.call(1, METHOD, &[record.arg()], &[]).unwrap_err().hr,
            DISP_E_EXCEPTION
        );
        let query = db.open("SELECT * FROM Product");
        query.method(1, &[value(VT_ERROR, DISP_E_PARAMNOTFOUND as u32 as u64)]);
        let columns = Dispatch::take(query.get(5, &[int(1)]));
        assert_eq!(text(columns.get(1, &[int(2)])), "S16");
        let row = Dispatch::take(query.method(2, &[]));
        assert_eq!(text(row.get(1, &[int(2)])), "first");
        assert_eq!(data(&query.method(2, &[]), VT_DISPATCH), 0);
        row.put(1, &[int(2), Text::new("changed").arg()]);
        query.method(3, &[int(MSIMODIFY_UPDATE), row.arg()]);
        let bad = query
            .call(3, METHOD, &[int(MSIMODIFY_VALIDATE_NEW), row.arg()], &[])
            .unwrap_err();
        assert_eq!(bad.hr, DISP_E_EXCEPTION);
        assert_eq!(text(query.method(6, &[])), "01Id");
        assert_eq!(text(query.method(6, &[])), "00");
        assert_eq!(text(query.method(6, &[])), "01Id");
        query.method(4, &[]);
        assert_eq!(text(query.method(6, &[])), "00");
        let summary = Dispatch::take(db.get(2, &[int(2)]));
        summary.put(1, &[int(2), Text::new("title").arg()]);
        summary.put(1, &[int(14), int(500)]);
        assert_eq!(summary.get(2, &[]), int(2));
        summary.method(3, &[]);
        let read = Dispatch::take(db.get(2, &[]));
        assert_eq!(text(read.get(1, &[int(2)])), "title");
        assert_eq!(read.get(1, &[int(14)]), int(500));
        assert_eq!(
            read.call(1, PUT, &[int(14), int(200)], &[-3])
                .unwrap_err()
                .hr,
            DISP_E_EXCEPTION
        );
        db.method(4, &[]);
        drop(db);
        query.method(1, &[]);
        let result = Dispatch::take(query.method(2, &[]));
        assert_eq!(text(result.get(1, &[int(2)])), "changed");
        drop(query);
        assert_eq!(result.get(2, &[int(1)]), int(7));
    }
}

#[test]
fn session_retains_its_installer_and_overrides_are_not_persisted_properties() {
    unsafe {
        let installer = Dispatch::installer();
        let db = installer.database();
        db.open("CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(0) NOT NULL LOCALIZABLE PRIMARY KEY Property)").method(1,&[]);
        db.open("INSERT INTO Property VALUES ('Token','old')")
            .method(1, &[]);
        let session = Dispatch::take(installer.method(2, &[db.arg(), int(1)]));
        assert_eq!(
            installer.call(2, METHOD, &[db.arg()], &[]).unwrap_err().hr,
            DISP_E_EXCEPTION
        );
        let address = installer.0;
        drop(installer);
        drop(db);
        let retained = Dispatch::take(session.get(1, &[]));
        assert_eq!(retained.0, address);
        let token = Text::new("Token");
        session.put(2, &[token.arg(), Text::new("new").arg()]);
        assert_eq!(text(session.get(2, &[token.arg()])), "new");
        assert_eq!(text(session.get(21, &[token.arg()])), "old");
        assert_eq!(
            session.method(10, &[Text::new("Token=\"new\"").arg()]),
            int(MSICONDITION_TRUE)
        );
        session.put(4, &[int(6), value(VT_BOOL, 0xffff)]);
        assert_eq!(data(&session.get(4, &[int(6)]), VT_BOOL), 0xffff);
        let denied = session
            .call(4, PUT, &[int(16), value(VT_BOOL, 0xffff)], &[-3])
            .unwrap_err();
        assert_eq!(denied.hr, DISP_E_EXCEPTION);
        let record = Dispatch::take(retained.method(1, &[int(1)]));
        record.put(1, &[int(0), Text::new("[Token]-[1]").arg()]);
        record.put(2, &[int(1), int(11)]);
        assert_eq!(text(session.method(11, &[record.arg()])), "new-11");
        let active = Dispatch::take(session.get(5, &[]));
        drop(session);
        let fresh = Dispatch::take(retained.method(2, &[active.arg()]));
        assert_eq!(text(fresh.get(2, &[token.arg()])), "old");
    }
}

pub(in crate::misc::msi) fn list_snapshot(name: &str, args: &[&str]) -> Call<Vec<String>> {
    unsafe {
        let installer = Dispatch::installer();
        let mut member = to_wide_z(name);
        let mut id = 0;
        let hr = dispatch::names(
            installer.0,
            &Guid::default(),
            &mut member.as_mut_ptr(),
            1,
            0x409,
            &mut id,
        );
        if hr != S_OK {
            return Err(hr);
        }
        let arguments: Vec<_> = args.iter().map(|s| Text::new(s)).collect();
        let params: Vec<_> = arguments.iter().map(Text::arg).collect();
        let value = installer
            .call(id, GET, &params, &[])
            .map_err(|error| error.hr)?;
        let list = Dispatch::take(value);
        let count = data(&list.get(1, &[]), VT_I4) as i32;
        Ok((0..count).map(|i| text(list.get(0, &[int(i)]))).collect())
    }
}

#[test]
fn string_list_items_and_independent_enumerators_keep_the_snapshot_alive() {
    unsafe {
        let list = Dispatch(lists::collection(vec!["Alpha".into(), "Ωmega".into()]));
        let mut qi = null_mut();
        assert_eq!(
            query_interface(list.0, &Kind::StringList.iid(), &mut qi),
            S_OK
        );
        assert_eq!(qi, list.0.cast());
        ComObj::release(qi.cast::<ComObj<Object>>());
        assert_eq!(data(&list.get(1, &[]), VT_I4), 2);
        assert_eq!(text(list.get(0, &[int(1)])), "Ωmega");
        for index in [-1, 2] {
            assert_eq!(
                list.call(0, GET, &[int(index)], &[]).unwrap_err().hr,
                DISP_E_BADINDEX
            );
        }
        let cursor = data(&list.method(-4, &[]), VT_UNKNOWN) as lists::Cursor;
        assert!(!cursor.is_null());
        drop(list);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        let enum_id = guid("00020404-0000-0000-c000-000000000046");
        assert_eq!(lists::query(cursor, &enum_id, &mut qi), S_OK);
        assert_eq!(cursor.cast::<c_void>(), qi);
        ComObj::release(cursor);

        let mut items = [0xcc; 50];
        let mut count = [0xaau8; 6];
        let fetched = count.as_mut_ptr().add(1).cast::<u32>();
        let out = items.as_mut_ptr().add(1);
        assert_eq!(lists::next(cursor, 1, null_mut(), fetched), E_POINTER);
        assert_eq!(fetched.read_unaligned(), 0);
        assert_eq!(lists::next(cursor, 1, out, null_mut()), S_OK);
        assert_eq!(text(items[1..25].try_into().unwrap()), "Alpha");
        let mut cloned = null_mut();
        assert_eq!(lists::duplicate(cursor, &mut cloned), S_OK);
        assert_ne!(cursor, cloned);
        assert_eq!(lists::skip(cursor, 1), S_OK);
        assert_eq!(lists::skip(cursor, 1), S_FALSE);
        assert_eq!(lists::next(cursor, 1, out, fetched), S_FALSE);
        assert_eq!(fetched.read_unaligned(), 0);
        assert_eq!(lists::next(cloned, 2, out, fetched), S_FALSE);
        assert_eq!(fetched.read_unaligned(), 1);
        assert_eq!(text(items[1..25].try_into().unwrap()), "Ωmega");
        assert_eq!(lists::reset(cloned), S_OK);
        assert_eq!(lists::next(cloned, 2, out, fetched), S_OK);
        assert_eq!(fetched.read_unaligned(), 2);
        assert_eq!(text(items[1..25].try_into().unwrap()), "Alpha");
        assert_eq!(text(items[25..49].try_into().unwrap()), "Ωmega");
        assert_eq!((items[0], items[49]), (0xcc, 0xcc));
        assert_eq!((count[0], count[5]), (0xaa, 0xaa));
        assert_eq!(ComObj::release(cursor), 0);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        assert_eq!(ComObj::release(cloned), 0);
        assert_eq!(DllCanUnloadNow(), S_OK);
    }
}

#[test]
fn registry_and_environment_use_the_current_guest_process() {
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const VARIABLE: &str = "MsiAutomationTemporaryVariable";
    struct Cleanup {
        key: HANDLE,
        path: Vec<u16>,
        saved: Option<String>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            crate::process::set_env(VARIABLE, self.saved.as_deref());
            unsafe {
                RegCloseKey(self.key);
                RegDeleteTreeW(HKCU, self.path.as_ptr());
            }
        }
    }
    unsafe {
        let installer = Dispatch::installer();
        let name = format!("MsiAutomation{}", std::process::id());
        let path = to_wide_z(&name);
        let key = Text::new(&name);
        let missing = installer.method(11, &[int(1), key.arg()]);
        assert_eq!(data(&missing, VT_BOOL), 0);
        let mut handle = null_mut();
        let mut disposition = 0;
        let mut class = to_wide_z("Fixture");
        assert_eq!(
            RegCreateKeyExW(
                HKCU,
                path.as_ptr(),
                0,
                class.as_mut_ptr(),
                1,
                0xf003f,
                null_mut(),
                &mut handle,
                &mut disposition
            ),
            ERROR_SUCCESS
        );
        assert_eq!(disposition, 1);
        let _guard = Cleanup {
            key: handle,
            path,
            saved: crate::process::get_env(VARIABLE),
        };
        let variable = Text::new(VARIABLE);
        installer.put(12, &[variable.arg(), Text::new("Guest 雪").arg()]);
        assert_eq!(
            text(installer.get(12, &[Text::new(&VARIABLE.to_ascii_lowercase()).arg()])),
            "Guest 雪"
        );
        assert_eq!(
            installer
                .call(
                    12,
                    PUT,
                    &[Text::new("bad=name").arg(), variable.arg()],
                    &[DISPID_PROPERTYPUT]
                )
                .unwrap_err()
                .hr,
            DISP_E_EXCEPTION
        );

        let label = Text::new("Data");
        let expanded = to_wide_z(&format!("Value = %{VARIABLE}%"));
        assert_eq!(
            RegSetValueExW(
                handle,
                label.0,
                0,
                2,
                expanded.as_ptr().cast(),
                (expanded.len() * 2) as u32
            ),
            ERROR_SUCCESS
        );
        let mut child = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                handle,
                to_wide_z("Nested").as_ptr(),
                0,
                null_mut(),
                1,
                0xf003f,
                null_mut(),
                &mut child,
                &mut disposition
            ),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(child), ERROR_SUCCESS);
        let lookup = |selector| installer.method(11, &[int(1), key.arg(), selector]);
        assert_eq!(data(&lookup(value(VT_EMPTY, 0)), VT_BOOL), 0xffff);
        assert_eq!(text(lookup(int(0))), "Fixture");
        assert_eq!(text(lookup(int(1))), "Data");
        assert_eq!(text(lookup(int(-1))), "Nested");
        assert_eq!(text(lookup(label.arg())), "Value = Guest 雪");
        for absent in [int(2), int(-2), int(i32::MIN)] {
            assert_eq!(data(&lookup(absent), VT_EMPTY), 0);
        }
        let read = |root| installer.call(11, METHOD, &[root, key.arg(), Text::new("").arg()], &[]);
        assert_eq!(read(int(1)).unwrap_err().hr, DISP_E_BADINDEX);
        assert_eq!(
            read(Text::new("remote").arg()).unwrap_err().hr,
            DISP_E_BADINDEX
        );
        assert_eq!(
            RegSetValueExW(
                handle,
                null(),
                0,
                4,
                0x8000_00abu32.to_le_bytes().as_ptr(),
                4
            ),
            ERROR_SUCCESS
        );
        assert_eq!(
            data(&read(int(HKCU as usize as i32)).unwrap(), VT_I4),
            0x8000_00ab
        );
        drop(_guard);
        assert_eq!(
            data(&installer.method(11, &[int(1), key.arg()]), VT_BOOL),
            0
        );
    }
}

#[test]
fn automation_file_hash_size_and_advertised_shortcut_return_independent_records() {
    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let temp = std::env::temp_dir().join(format!("pf-msi-dispatch-{}", std::process::id()));
    std::fs::create_dir(&temp).unwrap();
    let dir = Directory(temp);
    let _mount = crate::path::tests::scoped_mount_for_test(r"M:\AutomationTest", &dir.0);
    let (bytes, fields) = descriptor::advertised_shortcut_fixture();
    std::fs::write(dir.0.join("test.lnk"), bytes).unwrap();
    std::fs::write(dir.0.join("abc"), b"abc").unwrap();
    unsafe {
        let installer = Dispatch::installer();
        let abc = Text::new(r"M:\AutomationTest\abc");
        let link = Text::new(r"M:\AutomationTest\test.lnk");
        let missing = Text::new(r"M:\AutomationTest\missing");
        assert_eq!(data(&installer.method(15, &[abc.arg()]), VT_I4), 3);
        let hash = Dispatch::take(installer.method(47, &[abc.arg(), int(0)]));
        let shortcut = Dispatch::take(installer.get(46, &[link.arg()]));
        for (id, flags, args) in [
            (46, GET, vec![abc.arg()]),
            (47, METHOD, vec![abc.arg(), int(1)]),
            (47, METHOD, vec![missing.arg(), int(0)]),
            (15, METHOD, vec![missing.arg()]),
        ] {
            assert_eq!(
                installer.call(id, flags, &args, &[]).unwrap_err().hr,
                DISP_E_EXCEPTION
            );
        }
        drop(installer);
        std::fs::remove_file(dir.0.join("abc")).unwrap();
        std::fs::remove_file(dir.0.join("test.lnk")).unwrap();
        assert_eq!(data(&hash.get(0, &[]), VT_I4), 4);
        // RFC 1321 "abc" digest in MSI DWORD order.
        for (i, word) in [0x98500190, 0xb04fd23c, 0x7d3f96d6, 0x727fe128]
            .into_iter()
            .enumerate()
        {
            assert_eq!(data(&hash.get(2, &[int(1 + i as i32)]), VT_I4), word);
        }
        assert_eq!(data(&shortcut.get(0, &[]), VT_I4), 3);
        for (i, field) in fields.into_iter().enumerate() {
            assert_eq!(text(shortcut.get(1, &[int(1 + i as i32)])), field);
        }
    }
}
