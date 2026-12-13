//! Local, uncompressed SymSrv writes. Microsoft DbgHelp.h defines the
//! flags and SymSrvStoreSupplement describes the node/extension layout.
//! Never create a pointer file or load a symbol-server plug-in.

use super::{component, result, search, stores, Result, TEXT_A, TEXT_W};
use crate::misc::dbghelp::file_index::{index_key, read_index};
use crate::misc::dbghelp::paths_local::{
    create_symbol_file, explicit_local, join, store_file, Unit,
};
use crate::misc::imagehlp::LocalSnapshot;
use crate::types::*;

const COMPRESS: DWORD = 0x01;
const OVERWRITE: DWORD = 0x02;
const RETURN_INDEX: DWORD = 0x04;
const POINTER: DWORD = 0x08;
const PASS_IF_EXISTS: DWORD = 0x40;

fn store(root: &str, suffix: &str, input: &LocalSnapshot, flags: DWORD) -> Result<()> {
    match store_file(root, suffix) {
        Ok(_) if flags & PASS_IF_EXISTS != 0 => Ok(()),
        Ok(existing) if flags & OVERWRITE != 0 => {
            // Reuse ImageHlp's locked handle, inode and stale-byte checks.
            // A live module, hard link or redirected mount cannot be replaced.
            let current = LocalSnapshot::open(&existing, true)?;
            input.verify()?;
            current.commit(&input.bytes)
        }
        Ok(_) => Err(err::ERROR_FILE_EXISTS),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {
            create_symbol_file(root, &join(root, suffix), &input.bytes, || input.verify())
        }
        Err(error) => Err(error),
    }
}

unsafe fn publish<T: Unit>(
    process: HANDLE,
    path: *const T,
    node: Option<*const T>,
    source: *const T,
    flags: DWORD,
) -> Result<String> {
    let search = search(process, path)?;
    let supported = if node.is_some() {
        COMPRESS
    } else {
        COMPRESS | OVERWRITE | RETURN_INDEX | POINTER | PASS_IF_EXISTS
    };
    if flags & !supported != 0 || flags & OVERWRITE != 0 && flags & PASS_IF_EXISTS != 0 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if flags & (COMPRESS | POINTER) != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let root = stores(&search).next().ok_or(err::ERROR_NOT_SUPPORTED)?;
    let source = explicit_local(&T::input(source)?)?;
    let leaf = source.rsplit('\\').next().ok_or(err::ERROR_INVALID_NAME)?;
    component(leaf)?;
    let suffix = if let Some(node) = node {
        let node = T::input(node)?;
        component(&node)?;
        let (stem, ext) = leaf.rsplit_once('.').ok_or(err::ERROR_INVALID_NAME)?;
        if stem.is_empty() {
            return Err(err::ERROR_INVALID_NAME);
        }
        component(ext)?;
        format!(r"supplement\{node}\{ext}\{leaf}")
    } else {
        let index = index_key(&read_index(&source)?);
        if flags & RETURN_INDEX != 0 {
            // An index-only query never creates a directory or modifies
            // an existing symbol, even when the source is already stored.
            return Ok(index);
        }
        format!(r"{leaf}\{index}\{leaf}")
    };

    // Stage output validation too. Failure to represent a path in the
    // requested A/W buffer must not leave an unreported file behind.
    let output = join(&root, &suffix);
    T::output(&output)?;
    let input = LocalSnapshot::open(&source, false)?;
    if node.is_none() {
        // The file may have been replaced while opening the source.
        let index = index_key(&read_index(&source)?);
        if suffix != format!(r"{leaf}\{index}\{leaf}") {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
    }
    store(&root, &suffix, &input, flags)?;
    Ok(output)
}

pub unsafe extern "win64" fn SymSrvStoreFile(
    process: HANDLE,
    path: LPCSTR,
    source: LPCSTR,
    flags: DWORD,
) -> LPCSTR {
    result(publish(process, path, None, source, flags), &TEXT_A)
}

pub unsafe extern "win64" fn SymSrvStoreFileW(
    process: HANDLE,
    path: LPCWSTR,
    source: LPCWSTR,
    flags: DWORD,
) -> LPCWSTR {
    result(publish(process, path, None, source, flags), &TEXT_W)
}

pub unsafe extern "win64" fn SymSrvStoreSupplement(
    process: HANDLE,
    path: LPCSTR,
    node: LPCSTR,
    source: LPCSTR,
    flags: DWORD,
) -> LPCSTR {
    result(publish(process, path, Some(node), source, flags), &TEXT_A)
}

pub unsafe extern "win64" fn SymSrvStoreSupplementW(
    process: HANDLE,
    path: LPCWSTR,
    node: LPCWSTR,
    source: LPCWSTR,
    flags: DWORD,
) -> LPCWSTR {
    result(publish(process, path, Some(node), source, flags), &TEXT_W)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dbghelp::{
        module_file::tests::mock_pe,
        paths_local::{
            local_file,
            tests::{Fixture, Session, ROOT},
        },
        tests::build_minimal_pdb_with_id,
        SymSrvGetSupplement, SymSrvGetSupplementW,
    };
    use crate::teb::last_error;
    use std::{fs, ptr::null};

    const STORE: &str = r"M:\DbgPaths\store";

    #[test]
    fn file_index_only_and_duplicate_policy_preserve_the_stored_bytes() {
        let f = Fixture::new();
        let mut bytes = mock_pe();
        f.file("src/test.dll", &bytes);
        f.file("store/pingme.txt", b"");
        let source = u8::encode(&join(ROOT, r"src\test.dll"));
        let expected = join(STORE, r"test.dll\130456782000\test.dll");
        unsafe {
            let session = Session::new(STORE);
            let process = session.handle();
            let run = |flags| SymSrvStoreFile(process, null(), source.as_ptr(), flags);
            assert_eq!(u8::input(run(RETURN_INDEX)).unwrap(), "130456782000");
            assert!(local_file(&expected).is_err());
            assert_eq!(u8::input(run(0)).unwrap(), expected);
            let stored = local_file(&expected).unwrap();
            assert_eq!(fs::read(&stored).unwrap(), bytes);
            let previous = bytes.clone();
            bytes[0x2a0] ^= 7;
            f.file("src/test.dll", &bytes);
            assert!(run(0).is_null());
            assert_eq!(last_error(), err::ERROR_FILE_EXISTS);
            assert_eq!(u8::input(run(PASS_IF_EXISTS)).unwrap(), expected);
            assert_eq!(fs::read(&stored).unwrap(), previous);
            assert_eq!(u8::input(run(OVERWRITE)).unwrap(), expected);
            assert_eq!(fs::read(&stored).unwrap(), bytes);
            assert!(run(OVERWRITE | PASS_IF_EXISTS).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
            drop(session);
            assert!(run(0).is_null());
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn stores_pdb_and_supplement_with_unaligned_utf16_and_reads_through_existing_api() {
        let f = Fixture::new();
        let data = build_minimal_pdb_with_id("file.c", 0x120, 3, [0x75; 16], 10);
        f.file("src/Δ.pdb", &data);
        f.file("src/β.xml", b"<delta/>");
        f.file("store/pingme.txt", b"");
        let node = u16::encode("Δ.pdb");
        let store = u16::encode(&format!("srv*{STORE}"));
        let mut source = vec![0xa5];
        source.extend(
            u16::encode(&join(ROOT, r"src\Δ.pdb"))
                .into_iter()
                .flat_map(u16::to_le_bytes),
        );
        let xml = u16::encode(&join(ROOT, r"src\β.xml"));
        unsafe {
            let session = Session::new("");
            let h = session.handle();
            let name = SymSrvStoreFileW(h, store.as_ptr(), source.as_ptr().add(1).cast(), 0);
            let name = u16::input(name).unwrap();
            assert_eq!(
                name,
                join(STORE, r"Δ.pdb\75757575757575757575757575757575a\Δ.pdb")
            );
            assert_eq!(fs::read(local_file(&name).unwrap()).unwrap(), data);
            let extra = SymSrvStoreSupplementW(h, store.as_ptr(), node.as_ptr(), xml.as_ptr(), 0);
            let name = u16::input(extra).unwrap();
            assert_eq!(name, join(STORE, r"supplement\Δ.pdb\xml\β.xml"));
            assert_eq!(fs::read(local_file(&name).unwrap()).unwrap(), b"<delta/>");
            let copy = SymSrvGetSupplementW(
                h,
                store.as_ptr(),
                node.as_ptr(),
                u16::encode("β.xml").as_ptr(),
            );
            assert_eq!(u16::input(copy).unwrap(), name);
            let copy = SymSrvGetSupplement(
                h,
                u8::encode(STORE).as_ptr(),
                u8::encode("Δ.pdb").as_ptr(),
                u8::encode("β.xml").as_ptr(),
            );
            assert_eq!(u8::input(copy).unwrap(), name);
        }
    }

    #[test]
    fn blocks_nonlocal_pointer_compression_and_supplement_marker_before_creation() {
        let f = Fixture::new();
        f.file("src/test.xml", b"sample");
        f.file("store/pingme.txt", b"");
        f.file("store/supplement", b"stop");
        let source = u8::encode(&join(ROOT, r"src\test.xml"));
        let node = u8::encode("sample.dll");
        unsafe {
            let session = Session::new(STORE);
            let h = session.handle();
            assert!(SymSrvStoreSupplement(h, null(), node.as_ptr(), source.as_ptr(), 0).is_null());
            let marker = local_file(&join(STORE, "supplement")).unwrap();
            assert_eq!(fs::read(&marker).unwrap(), b"stop");
            assert!(
                SymSrvStoreSupplement(h, null(), node.as_ptr(), source.as_ptr(), COMPRESS)
                    .is_null()
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(SymSrvStoreFile(h, null(), source.as_ptr(), POINTER).is_null());
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(SymSrvStoreFile(
                h,
                c"srv*https://example.invalid".as_ptr().cast(),
                source.as_ptr(),
                0
            )
            .is_null());
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(
                SymSrvStoreSupplement(h, null(), c"..".as_ptr().cast(), source.as_ptr(), 0)
                    .is_null()
            );
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
        }
    }
}
