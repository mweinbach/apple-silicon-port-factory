//! Assembly metadata entry points share the IMetaDataDispenser scope
//! with rometadata. The filename API requires a PE image. Memory imports
//! can also contain a metadata root. See cor.h and coreclr's
//! src/dlls/mscoree/mscoree.cpp (ReOpenMetaDataWithMemoryEx).

use crate::com::Guid;
use crate::kernel32::memory::inaccessible;
use crate::misc::rometadata;
use crate::types::*;
use std::ffi::c_void;

pub unsafe extern "win64" fn GetAssemblyMDImport(
    name: LPCWSTR,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    if iid.is_null() || name.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_POINTER;
    }
    let (bytes, path) = match super::read_image(name) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !bytes.starts_with(b"MZ") {
        return 0x8007_000bu32 as i32; // COR_E_BADIMAGEFORMAT
    }
    rometadata::open_scope_from_bytes(&bytes, path, iid, out)
}

pub unsafe extern "win64" fn ReOpenMetaDataWithMemory(
    scope: *mut c_void,
    data: *const c_void,
    size: u32,
) -> HRESULT {
    ReOpenMetaDataWithMemoryEx(scope, data, size, 0)
}

pub unsafe extern "win64" fn ReOpenMetaDataWithMemoryEx(
    scope: *mut c_void,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    rometadata::reopen_scope(scope, data, size, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::clr::metadata::{test_asm::TestAsmBuilder, AssemblyImage};
    use crate::misc::rometadata::{IID_IMetaDataAssemblyImport, IID_IMetaDataTables};
    use crate::strings::{read_ansi_z, read_wide_z, to_wide_z};
    use std::ptr::{null, null_mut};

    unsafe fn slot(p: *mut c_void, index: usize) -> usize {
        p.cast::<*const usize>()
            .read_unaligned()
            .add(index)
            .read_unaligned()
    }

    #[test]
    fn metadata_file_and_memory_use_the_same_com_identity() {
        let root = std::env::temp_dir().join(format!("clr_import_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_import_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let fixture = root.join("first.dll");
        let file = to_wide_z(&format!(r"{prefix}\first.dll"));
        let mut b = TestAsmBuilder::new("First");
        b.add_assembly_ref("Sister");
        let first = b.build();
        std::fs::write(&fixture, &first).unwrap();
        let original = AssemblyImage::parse(&first).unwrap();
        let second = TestAsmBuilder::new("Replacement").build();
        unsafe {
            let mut scope = null_mut();
            let iid = &IID_IMetaDataAssemblyImport;
            assert_eq!(GetAssemblyMDImport(null(), iid, &mut scope), E_POINTER);
            assert!(scope.is_null());
            assert_eq!(
                GetAssemblyMDImport(file.as_ptr(), &Guid::ZERO, &mut scope),
                E_NOINTERFACE
            );
            assert!(scope.is_null());
            assert_eq!(GetAssemblyMDImport(file.as_ptr(), iid, &mut scope), S_OK);
            let props: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut *const c_void,
                *mut u32,
                *mut u32,
                LPWSTR,
                u32,
                *mut u32,
                *mut c_void,
                *mut u32,
            ) -> HRESULT = std::mem::transmute(slot(scope, 3));
            let name = || {
                let mut text = [0u16; 64];
                let mut len = 0;
                let mut alg = 0;
                let mut info = [0u8; 58];
                let ptr = info.as_mut_ptr().add(1);
                assert_eq!(
                    props(
                        scope,
                        0x2000_0001,
                        null_mut(),
                        null_mut(),
                        &mut alg,
                        text.as_mut_ptr(),
                        64,
                        &mut len,
                        ptr.cast(),
                        null_mut()
                    ),
                    S_OK
                );
                assert_eq!(ptr.cast::<[u16; 4]>().read_unaligned(), [1, 0, 0, 0]);
                assert_eq!(alg, 0x8004);
                let s = read_wide_z(text.as_ptr(), 64);
                assert_eq!(len as usize, s.len() + 1);
                s
            };
            assert_eq!(name(), "First");
            let mut tables = null_mut();
            assert_eq!(com_call_qi(scope, &IID_IMetaDataTables, &mut tables), S_OK);
            let get_string: unsafe extern "win64" fn(*mut c_void, u32, *mut *const u8) -> HRESULT =
                std::mem::transmute(slot(tables, 14));
            let mut old = null();
            assert_eq!(
                get_string(tables, original.assemblies[0].name, &mut old),
                S_OK
            );
            assert_eq!(read_ansi_z(old, 64), "First");
            let reload = |obj, flags| {
                ReOpenMetaDataWithMemoryEx(obj, second.as_ptr().cast(), second.len() as u32, flags)
            };
            assert_eq!(reload(scope, 0x20), E_INVALIDARG);
            assert_eq!(reload(first.as_ptr() as *mut _, 0), E_NOINTERFACE);
            assert!(ReOpenMetaDataWithMemory(scope, first.as_ptr().cast(), 17) < 0);
            assert_eq!(name(), "First");
            assert_eq!(reload(tables, 2), S_OK);
            assert_eq!(name(), "Replacement");
            assert_eq!(read_ansi_z(old, 64), "First");
            assert_eq!(com_call_release(tables), 1);
            assert_eq!(com_call_release(scope), 0);
            assert_eq!(reload(scope, 0), E_NOINTERFACE);
            std::fs::write(&fixture, b"invalid").unwrap();
            assert_eq!(
                GetAssemblyMDImport(file.as_ptr(), iid, &mut scope),
                0x8007_000bu32 as i32
            );
            assert!(scope.is_null());
        }
        std::fs::remove_file(fixture).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
