use super::super as rpc;
use super::registry::{Key, Value};
use super::*;
use crate::strings::to_wide_z;
use std::ffi::c_void;
use std::ptr;

const FIRST: Uuid = [0x31; 16];
const SECOND: Uuid = [0x72; 16];
const CLASS: Uuid = [0x56; 16];
const MODULE: &str = r"C:\Fixtures\Marshal.dll";
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

// Own a fresh guest key instead of changing the process-wide HKCR mapping.
struct Root {
    key: Key,
    name: Vec<u16>,
}
impl Root {
    unsafe fn new() -> Self {
        let name = format!("RpcProxyTest-{}", std::process::id());
        let (key, created) = Key::create(HKCU, &name).unwrap();
        assert!(created);
        Self {
            key,
            name: to_wide_z(&name),
        }
    }

    unsafe fn key(&self, path: &str) -> Option<Key> {
        Key::open(self.key.0, path).unwrap()
    }

    unsafe fn check(&self, path: &str, name: &str, expected: &str) {
        assert!(self.key(path).unwrap().read(name, 1024).unwrap() == Some(Value::string(expected)));
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        unsafe {
            crate::advapi32::RegDeleteTreeW(HKCU, self.name.as_ptr());
        }
    }
}

struct Files {
    list: [u8; 25],
    entries: [[u8; 81]; 2],
    stubs: [[u8; 33]; 2],
    tables: [[u8; 9]; 2],
    names: [u8; 9],
    ids: [[u8; 17]; 2],
}

impl Files {
    unsafe fn new() -> Box<Self> {
        let mut files = Box::new(Self {
            list: [0; 25],
            entries: [[0; 81]; 2],
            stubs: [[0; 33]; 2],
            tables: [[0; 9]; 2],
            names: [0; 9],
            ids: [[0; 17]; 2],
        });
        files.names[1..].copy_from_slice(&(b"IFixture\0".as_ptr() as usize).to_le_bytes());
        for (n, id) in [FIRST, SECOND].into_iter().enumerate() {
            files.ids[n][1..].copy_from_slice(&id);
            let address = files.ids[n].as_ptr().add(1) as usize;
            files.stubs[n][1..9].copy_from_slice(&address.to_le_bytes());
            files.stubs[n][17..21].copy_from_slice(&(n as u32 + 5).to_le_bytes());
            let stub = files.stubs[n].as_ptr().add(1) as usize;
            files.tables[n][1..].copy_from_slice(&stub.to_le_bytes());
            let tables = files.tables[n].as_ptr().add(1) as usize;
            files.entries[n][9..17].copy_from_slice(&tables.to_le_bytes());
            if n == 0 {
                let names = files.names.as_ptr().add(1) as usize;
                files.entries[n][17..25].copy_from_slice(&names.to_le_bytes());
            }
            files.entries[n][41..45].copy_from_slice(&[1, 0, n as u8 + 1, 0]);
            let file = files.entries[n].as_ptr().add(1) as usize;
            files.list[1 + n * 8..9 + n * 8].copy_from_slice(&file.to_le_bytes());
        }
        files
    }

    fn list(&self) -> usize {
        self.list.as_ptr() as usize + 1
    }
}

#[test]
fn registration_uses_all_files_and_releases_only_matching_guest_values() {
    unsafe {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new();
        let files = Files::new();
        let fallback = Registration::read(files.list(), 0).unwrap();
        assert_eq!(fallback.clsid, FIRST);
        let registration = Registration::read(files.list(), CLASS.as_ptr() as usize).unwrap();
        drop(files);
        let class = crate::misc::guid_string(CLASS.as_ptr());
        let first = format!(r"Interface\{}", crate::misc::guid_string(FIRST.as_ptr()));
        let second = format!(r"Interface\{}", crate::misc::guid_string(SECOND.as_ptr()));
        let clsid = format!(r"CLSID\{class}");
        let server = format!(r"{clsid}\InprocServer32");
        for _ in 0..2 {
            registration.apply(root.key.0, MODULE, false).unwrap();
            root.check(&first, "", "IFixture");
            root.check(&format!(r"{first}\ProxyStubClsid32"), "", &class);
            root.check(&format!(r"{first}\NumMethods"), "", "5");
            root.check(&format!(r"{second}\ProxyStubClsid32"), "", &class);
            root.check(&format!(r"{second}\NumMethods"), "", "6");
            root.check(&clsid, "", "PSFactoryBuffer");
            root.check(&server, "", MODULE);
            root.check(&server, "ThreadingModel", "Both");
        }
        registration.apply(root.key.0, "Other.dll", true).unwrap();
        root.check(&first, "", "IFixture");
        let alternative = crate::misc::guid_string(SECOND.as_ptr());
        let rebound = format!(r"{second}\ProxyStubClsid32");
        root.key(&rebound)
            .unwrap()
            .set("", Some(&Value::string(&alternative)))
            .unwrap();
        let (extra, _) = Key::create(root.key.0, &format!(r"{clsid}\TreatAs")).unwrap();
        extra.set("", Some(&Value::string(&alternative))).unwrap();
        registration.apply(root.key.0, MODULE, true).unwrap();
        assert!(root.key(&first).is_none());
        assert!(root.key(&server).is_none());
        root.check(&rebound, "", &alternative);
        root.check(&format!(r"{second}\NumMethods"), "", "6");
        root.check(&format!(r"{clsid}\TreatAs"), "", &alternative);
        registration.apply(root.key.0, MODULE, true).unwrap();
    }
}

#[test]
fn pending_registry_changes_restore_previous_typed_values_and_skip_newer_edits() {
    unsafe {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = Root::new();
        let (key, _) = Key::create(root.key.0, "Existing").unwrap();
        let data = Value {
            ty: 3,
            bytes: vec![0xff, 0x01, 0],
        };
        key.set("", Some(&data)).unwrap();
        {
            let mut batch = Batch::new(root.key.0, false).unwrap();
            batch
                .edit("Existing", &[("", "Temporary"), ("Custom", "Before")])
                .unwrap();
            batch.edit("Transient", &[("", "Temporary")]).unwrap();
            root.check("Transient", "", "Temporary");
            key.set("Custom", Some(&Value::string("Updated"))).unwrap();
            // Let the unfinished operation unwind without a commit.
        }
        assert!(key.read("", 8).unwrap() == Some(data));
        assert!(root.key("Transient").is_none());
        root.check("Existing", "Custom", "Updated");
    }
}

#[test]
fn malformed_file_lists_and_unsupported_versions_do_not_publish_partial_entries() {
    unsafe {
        let empty = [0usize];
        assert_eq!(
            Registration::read(empty.as_ptr() as usize, 0).err(),
            Some(E_NOINTERFACE)
        );
        assert_eq!(Registration::read(0, 0).err(), Some(E_POINTER));
        let mut files = Files::new();
        files.entries[1][43] = 6;
        assert_eq!(Registration::read(files.list(), 0).err(), Some(E_NOTIMPL));
        files.entries[1][43] = 2;
        files.stubs[1][17] = 1;
        assert_eq!(
            Registration::read(files.list(), 0).err(),
            Some(E_INVALIDARG)
        );
        files.stubs[1][17] = 3;
        files.ids[1][1..].copy_from_slice(&FIRST);
        assert_eq!(
            Registration::read(files.list(), 0).err(),
            Some(E_INVALIDARG)
        );
        files.list[9..17].copy_from_slice(&usize::MAX.to_le_bytes());
        assert_eq!(Registration::read(files.list(), 0).err(), Some(E_POINTER));
    }
}

#[test]
fn registration_exports_resolve_with_win64_signatures() {
    for (name, function) in [
        (
            "NdrDllRegisterProxy",
            rpc::NdrDllRegisterProxy
                as unsafe extern "win64" fn(*mut c_void, *const *const u8, *const u8) -> i32,
        ),
        ("NdrDllUnregisterProxy", rpc::NdrDllUnregisterProxy),
    ] {
        assert_eq!(
            crate::lookup("rpcrt4.dll", name),
            Some(function as *const ())
        );
        assert_eq!(
            unsafe { function(ptr::null_mut(), ptr::null(), ptr::null()) },
            E_HANDLE
        );
    }
}
