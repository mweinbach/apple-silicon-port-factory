//! CLR configuration streams. Adapted from Wine 12.0-rc2,
//! dlls/mscoree/config.c (Copyright 2010 Vincent Povirk) and
//! dlls/mscoree/tests/mscoree.c (Copyright 2010 Louis Lenders,
//! 2011 André Hentschel). LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::runtime::{file_error, ReadHandle};
use crate::com::{
    com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, ComPtr, Guid, IID_IStream,
};
use crate::kernel32::file::ReadFile;
use crate::misc::combase::interface::method;
use crate::types::*;
use std::ffi::c_void;
use std::sync::OnceLock;

enum Source {
    File(ReadHandle),
    Supplied(InputReference),
}

// The supplied stream may re-enter and change its vtable during Read.
// Validate the current slot even for the final Release.
struct InputReference(*mut c_void);

impl Drop for InputReference {
    fn drop(&mut self) {
        unsafe {
            match method(self.0, 2) {
                Ok(release) => {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                Err(hr) => log::warn!(
                    "mscoree!CorBindToRuntimeByCfg: IStream lost its Release method ({hr:#x})"
                ),
            }
        }
    }
}

type Stream = ComObj<Source>;

unsafe extern "win64" fn query(
    this: *mut Stream,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IStream])
}

unsafe extern "win64" fn read(
    this: *mut Stream,
    buf: *mut c_void,
    size: u32,
    count: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let file = match ComObj::inner(this) {
        Source::File(handle) => handle.0,
        Source::Supplied(stream) => {
            // Recheck the exact Read method after every guest call. Never
            // ask the supplied object for alternate interfaces, URLs or an
            // XML resolver. The local proxy owns the IStream identity.
            let original = stream.0;
            let callback = match method(original, 3) {
                Ok(callback) => callback,
                Err(hr) => return hr,
            };
            return crate::call_guest8(
                callback,
                original as u64,
                buf as u64,
                size as u64,
                count as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
        }
    };
    let mut n = 0;
    if ReadFile(file, buf, size, &mut n, std::ptr::null_mut()) == FALSE {
        return file_error(crate::teb::last_error());
    }
    if !count.is_null() {
        count.write_unaligned(n);
    }
    // The CLR stream returns S_OK even at EOF, with zero bytes read.
    S_OK
}

// This is the sequential, read-only configuration interface. The remaining
// slots have distinct Win64 prototypes and intentionally reject operations
// just as the CLR does, including Write's E_FAIL rather than E_NOTIMPL.
unsafe extern "win64" fn write(_: *mut Stream, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
    E_FAIL
}
unsafe extern "win64" fn seek(_: *mut Stream, _: i64, _: u32, _: *mut u64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn set_size(_: *mut Stream, _: u64) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn copy_to(
    _: *mut Stream,
    _: *mut c_void,
    _: u64,
    _: *mut u64,
    _: *mut u64,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn commit(_: *mut Stream, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn revert(_: *mut Stream) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn region(_: *mut Stream, _: u64, _: u64, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn stat(_: *mut Stream, _: *mut c_void, _: u32) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "win64" fn clone_stream(_: *mut Stream, _: *mut *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn stream_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<Source> as *const () as usize,
            com_release::<Source> as *const () as usize,
            read as *const () as usize,
            write as *const () as usize,
            seek as *const () as usize,
            set_size as *const () as usize,
            copy_to as *const () as usize,
            commit as *const () as usize,
            revert as *const () as usize,
            region as *const () as usize,
            region as *const () as usize,
            stat as *const () as usize,
            clone_stream as *const () as usize,
        ]
    })
}

// XmlLite ordinarily queries several alternative input interfaces. Keep
// these queries on our local, read-only wrapper instead of following a
// pointer returned by guest QueryInterface.
pub(super) unsafe fn checked_input(stream: *mut c_void) -> Result<ComPtr, HRESULT> {
    method(stream, 0)?;
    method(stream, 2)?;
    method(stream, 3)?;
    let add_ref = method(stream, 1)?;
    crate::call_guest8(add_ref, stream as u64, 0, 0, 0, 0, 0, 0, 0);
    let input = InputReference(stream);
    let proxy = ComObj::new(stream_vtable(), Source::Supplied(input));
    ComPtr::from_raw(proxy.cast()).ok_or(E_OUTOFMEMORY)
}

pub unsafe extern "win64" fn CreateConfigStream(
    filename: LPCWSTR,
    stream: *mut *mut c_void,
) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    } // COR_E_NULLREFERENCE
    if filename.is_null() {
        return E_FAIL;
    }
    let file = match ReadHandle::open(filename) {
        Ok(file) => file,
        Err(err::ERROR_FILE_NOT_FOUND) => return crate::misc::clr::COR_E_FILENOTFOUND,
        Err(_) => return E_FAIL,
    };
    stream.write_unaligned(ComObj::new(stream_vtable(), Source::File(file)).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, IID_ISequentialStream};
    use crate::strings::to_wide_z;

    #[test]
    fn invalidated_input_does_not_dispatch_stale_methods() {
        #[repr(C)]
        struct TestStream {
            table: *const usize,
            refs: u32,
        }

        unsafe extern "win64" fn retain(input: *mut TestStream) -> u32 {
            let refs = &raw mut (*input).refs;
            let next = refs.read_unaligned() + 1;
            refs.write_unaligned(next);
            next
        }
        unsafe extern "win64" fn release(input: *mut TestStream) -> u32 {
            let refs = &raw mut (*input).refs;
            let next = refs.read_unaligned() - 1;
            refs.write_unaligned(next);
            next
        }
        unsafe extern "win64" fn invalidate(
            input: *mut TestStream,
            _: *mut c_void,
            _: u32,
            _: *mut u32,
        ) -> HRESULT {
            (&raw mut (*input).table).write_unaligned(std::ptr::null());
            E_FAIL
        }

        static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
        let table = register_vtable_once(&VTABLE, || {
            [
                query as *const () as usize,
                retain as *const () as usize,
                release as *const () as usize,
                invalidate as *const () as usize,
            ]
        });
        let mut input = TestStream { table, refs: 1 };
        let object = (&raw mut input).cast();
        unsafe {
            let proxy = checked_input(object).unwrap();
            assert_eq!(input.refs, 2);
            drop(proxy);
            assert_eq!(input.refs, 1);

            let proxy = checked_input(object).unwrap();
            assert_eq!(com_call_slot(proxy.as_ptr(), 3, 0, 0, 0), E_FAIL);
            assert!(com_call_slot(proxy.as_ptr(), 3, 0, 0, 0) < 0);
            drop(proxy);
            assert_eq!(input.refs, 2);
            assert!(checked_input(object).is_err());
        }
    }

    #[test]
    fn config_stream_reads_sequentially_and_closes_on_final_release() {
        let root = std::env::temp_dir().join(format!("clr_stream_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_stream_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let xml = b"<configuration/>";
        std::fs::write(root.join("sample.config"), xml).unwrap();
        let filename = to_wide_z(&format!(r"{prefix}\sample.config"));
        let missing = to_wide_z(&format!(r"{prefix}\missing.config"));
        let entry: unsafe extern "win64" fn(LPCWSTR, *mut *mut c_void) -> HRESULT =
            CreateConfigStream;
        assert_eq!(
            crate::lookup("mscoree.dll", "CreateConfigStream"),
            Some(entry as *const ())
        );
        unsafe {
            let mut storage = [0xa5u8; 15];
            let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let count = storage.as_mut_ptr().add(9).cast::<u32>();
            out.write_unaligned(std::ptr::null_mut());
            assert_eq!(entry(filename.as_ptr(), std::ptr::null_mut()), E_POINTER);
            assert_eq!(entry(std::ptr::null(), out), E_FAIL);
            assert_eq!(
                entry(missing.as_ptr(), out),
                crate::misc::clr::COR_E_FILENOTFOUND
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(entry(filename.as_ptr(), out), S_OK);
            let stream = out.read_unaligned();
            assert!(!stream.is_null());
            let mut alias = std::ptr::null_mut();
            assert_eq!(com_call_qi(stream, &IID_IStream, &mut alias), S_OK);
            assert_eq!(alias, stream);
            assert_eq!(com_call_release(alias), 1);
            assert_eq!(
                com_call_qi(stream, &IID_ISequentialStream, &mut alias),
                E_NOINTERFACE
            );
            assert!(alias.is_null());
            let mut buf = [0u8; 32];
            assert_eq!(
                com_call_slot(stream, 3, buf.as_mut_ptr() as u64, 3, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(stream, 3, buf.as_mut_ptr().add(3) as u64, 29, count as u64),
                S_OK
            );
            assert_eq!(count.read_unaligned() as usize, xml.len() - 3);
            assert_eq!(&buf[..xml.len()], xml);
            assert_eq!(
                com_call_slot(stream, 3, buf.as_mut_ptr() as u64, 32, count as u64),
                S_OK
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(
                com_call_slot(stream, 4, buf.as_ptr() as u64, 3, count as u64),
                E_FAIL
            );
            assert_eq!(com_call_slot(stream, 5, 0, 0, 0), E_NOTIMPL);
            assert_eq!(
                com_call_slot(stream, 13, (&mut alias as *mut *mut c_void) as u64, 0, 0),
                E_NOTIMPL
            );
            assert_eq!(com_call_release(stream), 0);
            assert_eq!((storage[0], storage[13]), (0xa5, 0xa5));
        }
        assert_eq!(std::fs::read(root.join("sample.config")).unwrap(), xml);
        std::fs::remove_file(root.join("sample.config")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
