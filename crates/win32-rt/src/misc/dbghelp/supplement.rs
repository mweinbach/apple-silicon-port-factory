//! Local symbol supplements. Wine 12.0-rc2 dlls/dbghelp/dbghelp.spec
//! leaves these APIs stubbed. The signatures and layout follow Microsoft
//! DbgHelp.h and the SymSrvDeltaName / SymSrvStoreSupplement documentation.
//! Explicit writes use the local VFS. No provider is loaded or contacted.

mod store;
pub use store::{SymSrvStoreFile, SymSrvStoreFileW, SymSrvStoreSupplement, SymSrvStoreSupplementW};

use super::file_index::{index_key, read_index};
use super::paths_local::{explicit_local, local_component, session_path, store_file, store_root, Unit};
use crate::types::*;
use std::cell::RefCell;
use std::ptr::null;
use std::thread::LocalKey;

type Result<T> = std::result::Result<T, DWORD>;

thread_local! {
    static TEXT_A: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static TEXT_W: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

// DbgHelp owns the returned text. The next call may reuse the buffer.
// Read every input before replacing it, including a prior delta result
// supplied as the File argument of SymSrvGetSupplement.
fn result<T: Unit + 'static>(text: Result<String>, key: &'static LocalKey<RefCell<Vec<T>>>) -> *const T {
    match text.and_then(|s| T::output(&s)) {
        Ok(encoded) => key.with(|slot| {
            let mut buf = slot.borrow_mut();
            *buf = encoded;
            buf.as_ptr()
        }),
        Err(error) => {
            crate::teb::set_last_error(error);
            null()
        }
    }
}

fn component(name: &str) -> Result<()> {
    if name.contains(['%', ';']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    local_component(name)
}

unsafe fn search<T: Unit>(process: HANDLE, path: *const T) -> Result<String> {
    let current = session_path(process)?;
    if path.is_null() {
        Ok(current)
    } else {
        T::read(path, 32768)
    }
}

fn stores(search: &str) -> impl Iterator<Item = String> + '_ {
    search.split(';').filter_map(|element| store_root(element).ok())
}

unsafe fn delta<T: Unit>(
    process: HANDLE,
    path: *const T,
    kind: *const T,
    file1: *const T,
    file2: *const T,
) -> Result<String> {
    let search = search(process, path)?;
    let extension = T::input(kind)?;
    component(&extension)?;
    if extension.contains('.') {
        return Err(err::ERROR_INVALID_NAME);
    }
    let first = explicit_local(&T::input(file1)?)?;
    let second = explicit_local(&T::input(file2)?)?;
    // The local SymSrv naming convention applies only to a symbol store,
    // not to an arbitrary directory in the symbol search path.
    if stores(&search).next().is_none() {
        log::warn!("dbghelp!SymSrvDeltaName requires a local symbol store");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let a = index_key(&read_index(&first)?);
    let b = index_key(&read_index(&second)?);
    Ok(format!("{a}-{b}.{extension}"))
}

unsafe fn supplement<T: Unit>(
    process: HANDLE,
    path: *const T,
    node: *const T,
    file: *const T,
) -> Result<String> {
    let search = search(process, path)?;
    let node = T::input(node)?;
    let file = T::input(file)?;
    component(&node)?;
    component(&file)?;
    let (stem, extension) = file.rsplit_once('.').ok_or(err::ERROR_INVALID_NAME)?;
    if stem.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    component(extension)?;
    let suffix = format!(r"supplement\{node}\{extension}\{file}");
    let mut error = err::ERROR_NOT_SUPPORTED;
    for store in stores(&search) {
        match store_file(&store, &suffix) {
            Ok(path) => return Ok(path),
            Err(err::ERROR_PATH_NOT_FOUND | err::ERROR_FILE_NOT_FOUND) => error = err::ERROR_FILE_NOT_FOUND,
            Err(e) => return Err(e),
        }
    }
    if error == err::ERROR_NOT_SUPPORTED {
        log::warn!("dbghelp!SymSrvGetSupplement requires a local symbol store");
    }
    Err(error)
}

pub unsafe extern "win64" fn SymSrvDeltaName(
    process: HANDLE,
    path: LPCSTR,
    kind: LPCSTR,
    file1: LPCSTR,
    file2: LPCSTR,
) -> LPCSTR {
    result(delta(process, path, kind, file1, file2), &TEXT_A)
}

pub unsafe extern "win64" fn SymSrvDeltaNameW(
    process: HANDLE,
    path: LPCWSTR,
    kind: LPCWSTR,
    file1: LPCWSTR,
    file2: LPCWSTR,
) -> LPCWSTR {
    result(delta(process, path, kind, file1, file2), &TEXT_W)
}

pub unsafe extern "win64" fn SymSrvGetSupplement(
    process: HANDLE,
    path: LPCSTR,
    node: LPCSTR,
    file: LPCSTR,
) -> LPCSTR {
    result(supplement(process, path, node, file), &TEXT_A)
}

pub unsafe extern "win64" fn SymSrvGetSupplementW(
    process: HANDLE,
    path: LPCWSTR,
    node: LPCWSTR,
    file: LPCWSTR,
) -> LPCWSTR {
    result(supplement(process, path, node, file), &TEXT_W)
}

#[cfg(test)]
mod tests {
    use super::super::{
        module_file::tests::mock_pe,
        paths_local::{
            join, local_directory,
            tests::{Fixture, Session, ROOT},
        },
        tests::build_minimal_pdb_with_id,
    };
    use super::*;
    use crate::teb::last_error;

    const STORE: &str = r"M:\DbgPaths\store";
    const DELTA: &str = "130456782000-3F3D64762000.xml";
    const NODE: &str = "thing.dll";

    #[test]
    fn a_delta_name_can_be_passed_back_to_find_the_existing_supplement() {
        let f = Fixture::new();
        let mut image = mock_pe();
        f.file("older/thing.dll", &image);
        image[0x88..0x8c].copy_from_slice(&0x3f3d_6476u32.to_le_bytes());
        f.file("newer/thing.dll", &image);
        f.file("store/pingme.txt", b"");
        let name = format!("store/supplement/{NODE}/xml/{DELTA}");
        f.file(&name, b"<delta/>");
        let first = u8::encode(&join(ROOT, r"older\thing.dll"));
        let second = u8::encode(&join(ROOT, r"newer\thing.dll"));
        let xml = u8::encode("xml");
        let node = u8::encode(NODE);
        unsafe {
            let session = Session::new(&format!("{ROOT};{STORE}"));
            let h = session.handle();
            let delta = SymSrvDeltaName(h, null(), xml.as_ptr(), first.as_ptr(), second.as_ptr());
            assert_eq!(u8::input(delta).unwrap(), DELTA);
            // The output reuses the same per-thread buffer as its input.
            let path = SymSrvGetSupplement(h, null(), node.as_ptr(), delta);
            assert_eq!(u8::input(path).unwrap(), join(ROOT, &name.replace('/', "\\")));
            let wrong = u8::encode("absent.dll");
            assert!(SymSrvGetSupplement(h, null(), wrong.as_ptr(), u8::encode(DELTA).as_ptr()).is_null());
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
            assert!(local_directory(&join(STORE, r"supplement\absent.dll")).is_err());
            drop(session);
            assert!(SymSrvDeltaName(h, null(), xml.as_ptr(), first.as_ptr(), second.as_ptr()).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn wide_delta_indexes_include_guid_and_age_and_explicit_local_store() {
        let f = Fixture::new();
        let guid = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        f.file("old.pdb", &build_minimal_pdb_with_id("src.c", 0x110, 3, guid, 1));
        f.file("new.pdb", &build_minimal_pdb_with_id("src.c", 0x110, 8, guid, 10));
        let id = "0403020106050807090A0B0C0D0E0F10";
        let expected = format!("{id}1-{id}a.xml");
        let name = format!("store/supplement/Δ.pdb/xml/{expected}");
        f.file(&name, b"data");
        let store = u16::encode(&format!("sRv*{STORE}"));
        let a = u16::encode(&join(ROOT, "old.pdb"));
        let b = u16::encode(&join(ROOT, "new.pdb"));
        let mut node = vec![0xa5];
        node.extend(u16::encode("Δ.pdb").into_iter().flat_map(u16::to_le_bytes));
        unsafe {
            let session = Session::new("");
            let h = session.handle();
            let delta =
                SymSrvDeltaNameW(h, store.as_ptr(), u16::encode("xml").as_ptr(), a.as_ptr(), b.as_ptr());
            assert_eq!(u16::input(delta).unwrap(), expected);
            let path = SymSrvGetSupplementW(h, store.as_ptr(), node.as_ptr().add(1).cast(), delta);
            assert_eq!(u16::input(path).unwrap(), join(ROOT, &name.replace('/', "\\")));
        }
    }

    #[test]
    fn refuses_nonlocal_stores_untrusted_components_and_mount_redirection() {
        let f = Fixture::new();
        f.file("store/pingme.txt", b"");
        f.file("elsewhere/thing.dll/xml/item.xml", b"");
        let other = local_directory(&join(ROOT, "elsewhere")).unwrap();
        let _nested = crate::path::tests::scoped_mount_for_test(&join(STORE, "supplement"), &other);
        unsafe {
            let session = Session::new(STORE);
            let h = session.handle();
            let xml = u8::encode("item.xml");
            let node = u8::encode(NODE);
            assert!(SymSrvGetSupplement(h, null(), node.as_ptr(), xml.as_ptr()).is_null());
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            for path in [
                "srv**https://symbols.invalid",
                r"srv*\\server\dir",
                r"srv*M:\DbgPaths\elsewhere\..\store",
                "srv*",
                ROOT,
                r"symsrv*custom.dll*M:\DbgPaths\store",
            ] {
                let path = u8::encode(path);
                assert!(SymSrvGetSupplement(h, path.as_ptr(), node.as_ptr(), xml.as_ptr()).is_null());
                assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            }
            for bad in
                ["..", r"..\file.dll", "a/thing.dll", "aux.txt", "con.txt", "LPT².tmp", "a:stream", "%tmp%"]
            {
                let bad = u8::encode(bad);
                assert!(SymSrvGetSupplement(h, null(), bad.as_ptr(), xml.as_ptr()).is_null());
                assert_eq!(last_error(), err::ERROR_INVALID_NAME);
                assert!(SymSrvGetSupplement(h, null(), node.as_ptr(), bad.as_ptr()).is_null());
                assert_eq!(last_error(), err::ERROR_INVALID_NAME);
            }
            let first = u8::encode(&join(ROOT, r"..\outside.dll"));
            let kind = u8::encode("xml");
            assert!(SymSrvDeltaName(h, null(), kind.as_ptr(), first.as_ptr(), first.as_ptr()).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
        }
    }

    #[test]
    fn supplement_exports_preserve_the_const_pointer_abi() {
        let da: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, LPCSTR, LPCSTR) -> LPCSTR = SymSrvDeltaName;
        let dw: unsafe extern "win64" fn(HANDLE, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR) -> LPCWSTR =
            SymSrvDeltaNameW;
        let sa: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, LPCSTR) -> LPCSTR = SymSrvGetSupplement;
        let sw: unsafe extern "win64" fn(HANDLE, LPCWSTR, LPCWSTR, LPCWSTR) -> LPCWSTR = SymSrvGetSupplementW;
        for (name, f) in [
            ("SymSrvDeltaName", da as *const ()),
            ("SymSrvDeltaNameW", dw as *const ()),
            ("SymSrvGetSupplement", sa as *const ()),
            ("SymSrvGetSupplementW", sw as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(f));
        }
    }
}
